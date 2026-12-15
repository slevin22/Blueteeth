/*
 * Device discovery for the console. See discovery.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "discovery.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    DISCOVERY_MAX_DEVICES = 32,
    DISCOVERY_MAX_NAME    = 31, // longest name an advertisement can carry

    // Inquiry length in 1.28 s units (Core 5.3, Vol 4, Part E, 7.1.1): ~10 s.
    DISCOVERY_INQUIRY_UNITS = 8,
    // LE results are collected a little longer than the inquiry runs.
    DISCOVERY_DURATION_MS = 11000,
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool      used;
    bool      is_le;
    uint8_t   address_type;
    bd_addr_t address;
} discovery_device_t;

static discovery_device_t                     discovery_devices[DISCOVERY_MAX_DEVICES];
static bool                                   discovery_running;
static btstack_timer_source_t                 discovery_timer;
static btstack_packet_callback_registration_t discovery_hci_registration;

// =============================================================================
// Helpers
// =============================================================================

// Adds a device. False if it was already listed (so it isn't printed twice)
// or the table is full.
static bool discovery_remember(bool is_le, uint8_t address_type, const uint8_t address[6])
{
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (device->used && memcmp(device->address, address, BD_ADDR_LEN) == 0) {
            return false;
        }
    }
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (!device->used) {
            device->used         = true;
            device->is_le        = is_le;
            device->address_type = address_type;
            memcpy(device->address, address, BD_ADDR_LEN);
            return true;
        }
    }
    return false;
}

// Copies a printable version of an advertised name. Advertising data is
// untrusted: the length is bounded and non-printable bytes are replaced.
static void discovery_copy_name(char *out, const uint8_t *data, uint8_t len)
{
    size_t count = len < DISCOVERY_MAX_NAME ? len : DISCOVERY_MAX_NAME;
    for (size_t i = 0; i < count; i++) {
        out[i] = (data[i] >= 0x20 && data[i] < 0x7F) ? (char)data[i] : '?';
    }
    out[count] = '\0';
}

static void discovery_le_name(const uint8_t *ad_data, uint8_t ad_len, char *name)
{
    name[0] = '\0';
    ad_context_t context;
    for (ad_iterator_init(&context, ad_len, ad_data); ad_iterator_has_more(&context);
         ad_iterator_next(&context)) {
        uint8_t type = ad_iterator_get_data_type(&context);
        if (type == BLUETOOTH_DATA_TYPE_COMPLETE_LOCAL_NAME ||
            type == BLUETOOTH_DATA_TYPE_SHORTENED_LOCAL_NAME) {
            discovery_copy_name(name, ad_iterator_get_data(&context),
                                ad_iterator_get_data_len(&context));
            return;
        }
    }
}

static void discovery_on_inquiry_result(const uint8_t *packet)
{
    bd_addr_t address;
    gap_event_inquiry_result_get_bd_addr(packet, address);
    if (!discovery_remember(false, 0, address)) {
        return;
    }

    char name[DISCOVERY_MAX_NAME + 1] = "";
    if (gap_event_inquiry_result_get_name_available(packet)) {
        discovery_copy_name(name, gap_event_inquiry_result_get_name(packet),
                            gap_event_inquiry_result_get_name_len(packet));
    }
    printf("[scan] classic %s  class 0x%06" PRIx32 "  %s\n", bd_addr_to_str(address),
           gap_event_inquiry_result_get_class_of_device(packet), name);
}

static void discovery_finish(btstack_timer_source_t *timer)
{
    (void)timer;
    discovery_running = false;
    printf("[scan] done. Pair with: pair <address>\n");
}

static void discovery_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                   uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET || !discovery_running) {
        return;
    }
    if (hci_event_packet_get_type(packet) == GAP_EVENT_INQUIRY_RESULT) {
        discovery_on_inquiry_result(packet);
    }
}

// =============================================================================
// Public API
// =============================================================================

void discovery_init(void)
{
    discovery_hci_registration.callback = &discovery_on_hci_event;
    hci_add_event_handler(&discovery_hci_registration);
    btstack_run_loop_set_timer_handler(&discovery_timer, &discovery_finish);
}

void discovery_start(void)
{
    if (discovery_running) {
        printf("[scan] already scanning\n");
        return;
    }
    memset(discovery_devices, 0, sizeof discovery_devices);
    discovery_running = true;

    uint8_t status = gap_inquiry_start(DISCOVERY_INQUIRY_UNITS);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[scan] Classic inquiry failed to start (0x%02x); LE only\n", status);
    }
    btstack_run_loop_set_timer(&discovery_timer, DISCOVERY_DURATION_MS);
    btstack_run_loop_add_timer(&discovery_timer);
    printf("[scan] scanning for about 10 s; put the device in pairing mode now\n");
}

bool discovery_active(void)
{
    return discovery_running;
}

void discovery_on_le_report(uint8_t address_type, const uint8_t address[6], int8_t rssi,
                            const uint8_t *ad_data, uint8_t ad_len)
{
    if (!discovery_remember(true, address_type, address)) {
        return;
    }
    char name[DISCOVERY_MAX_NAME + 1];
    discovery_le_name(ad_data, ad_len, name);
    printf("[scan] le      %s  %-6s  %4d dBm  %s\n", bd_addr_to_str(address),
           address_type == BD_ADDR_TYPE_LE_PUBLIC ? "public" : "random", rssi, name);
}

bool discovery_lookup(const uint8_t address[6], bool *is_le, uint8_t *address_type)
{
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        const discovery_device_t *device = &discovery_devices[i];
        if (device->used && memcmp(device->address, address, BD_ADDR_LEN) == 0) {
            *is_le        = device->is_le;
            *address_type = device->address_type;
            return true;
        }
    }
    return false;
}
