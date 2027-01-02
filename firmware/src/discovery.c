/*
 * Device discovery. See discovery.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "discovery.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "btstack.h"
#include "hid_le.h"
#include "name_cut.h"
#include "pairing.h"
#include "switch2.h"
#include "tunnel_msg.h"

// =============================================================================
// Constants
// =============================================================================

// Devices a scan keeps. Fewer on the ESP32, whose RAM is short with Wi-Fi on
// (docs/esp32.md, "Memory").
#if BLUETEETH_ESP32
#define DISCOVERY_MAX_DEVICES 32
#else
#define DISCOVERY_MAX_DEVICES 64
#endif

enum {
    DISCOVERY_MAX_NAME   = TUNNEL_MAX_NAME,
    DISCOVERY_PRINT_NAME = 31, // console lines stay short

    // Console scan: inquiry length in 1.28 s units (Core 5.3, Vol 4, Part E,
    // 7.1.1), ~10 s, with LE results collected a little longer.
    DISCOVERY_CONSOLE_UNITS = 8,
    DISCOVERY_CONSOLE_MS    = 11000,

    // Service scans of 10 s or more leave the last 4 s of the inquiry for
    // asking nameless Classic devices their names.
    DISCOVERY_NAME_TIME_S = 4,
    DISCOVERY_MAX_UNITS   = 0x30, // the inquiry's longest
    // Stopping an inquiry takes the radio a moment, and BTstack refuses a new
    // one until then: how often it's tried.
    DISCOVERY_INQUIRY_RETRY_MS = 50,

    // SCAN_RESULT again for a signal change of 3 dB or more, at most once a second.
    DISCOVERY_RSSI_STEP     = 3,
    DISCOVERY_RSSI_EVERY_MS = 1000,

    // LE advertising report types that can't be connected to (Core 5.3,
    // Vol 4, Part E, 7.7.65.2): ADV_SCAN_IND and ADV_NONCONN_IND.
    DISCOVERY_ADV_SCAN_IND    = 2,
    DISCOVERY_ADV_NONCONN_IND = 3,
    DISCOVERY_SCAN_RSP        = 4,

    // LE Limited / General Discoverable Mode flags (CSS v11, Part A, 1.3).
    DISCOVERY_LE_DISCOVERABLE = 0x03,

    // How much stronger than the weakest a device nobody looks for must be to
    // take its place in a full table.
    DISCOVERY_STRONGER = 6,

    // BOOTSEL: what counts as an input device. Classic: the Peripheral major
    // device class (keyboards, mice, gamepads; Assigned Numbers 2.8.2). LE:
    // the HID appearance category (0x03C0–0x03FF) or the HID service.
    DISCOVERY_MAJOR_SHIFT      = 8,
    DISCOVERY_MAJOR_MASK       = 0x1F,
    DISCOVERY_MAJOR_PERIPHERAL = 0x05,
    DISCOVERY_APPEARANCE_SHIFT = 6,
    DISCOVERY_APPEARANCE_HID   = 0x0F,
};

// Who a scan is for.
enum {
    DISCOVERY_FOR_CONSOLE = 0,
    DISCOVERY_FOR_SERVICE = 1,
    DISCOVERY_FOR_BUTTON  = 2,
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool      used;
    bool      is_le;
    uint8_t   address_type;
    bd_addr_t address;
    int8_t    rssi;
    uint32_t  class_of_device;
    uint16_t  appearance;
    uint8_t   flags;
    bool      hid; // LE: advertises the HID service or a HID appearance
    bool      kept; // LE: one worth pairing, never given up for another
    uint8_t   name_length;
    char      name[DISCOVERY_MAX_NAME];
    // Classic: for a remote name request.
    uint8_t   page_scan_repetition_mode;
    uint16_t  clock_offset;
    bool      name_asked;
    // What the service was last told.
    bool      sent;
    int8_t    sent_rssi;
    uint32_t  sent_ms;
} discovery_device_t;

static discovery_device_t                     discovery_devices[DISCOVERY_MAX_DEVICES];
static bool                                   discovery_running;
static uint8_t                                discovery_for; // DISCOVERY_FOR_*
static bool                                   discovery_inquiring;
static uint8_t                                discovery_inquiry_due; // units: refused, tried again
static btstack_timer_source_t                 discovery_inquiry_timer;
static discovery_device_t                    *discovery_name_pending;
// Stopped, but the radio hasn't said that it is over (discovery_ending).
static bool                                   discovery_inquiry_ending;
static bool                                   discovery_name_ending;
static btstack_timer_source_t                 discovery_timer;
static btstack_packet_callback_registration_t discovery_hci_registration;

static void discovery_button_check(const discovery_device_t *device);

// =============================================================================
// Helpers: the device table
// =============================================================================

static discovery_device_t *discovery_find(const uint8_t address[6])
{
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (device->used && memcmp(device->address, address, BD_ADDR_LEN) == 0) {
            return device;
        }
    }
    return NULL;
}

// Whether an LE advertisement is a keyboard's, mouse's or controller's.
static bool discovery_ad_is_hid(const uint8_t *ad, uint8_t ad_len)
{
    ad_context_t context;
    for (ad_iterator_init(&context, ad_len, ad); ad_iterator_has_more(&context);
         ad_iterator_next(&context)) {
        uint8_t        type   = ad_iterator_get_data_type(&context);
        const uint8_t *data   = ad_iterator_get_data(&context);
        uint8_t        length = ad_iterator_get_data_len(&context);
        if (type == BLUETOOTH_DATA_TYPE_APPEARANCE && length >= 2) {
            if ((little_endian_read_16(data, 0) >> DISCOVERY_APPEARANCE_SHIFT) ==
                DISCOVERY_APPEARANCE_HID) {
                return true;
            }
        } else if (type == BLUETOOTH_DATA_TYPE_INCOMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS ||
                   type == BLUETOOTH_DATA_TYPE_COMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS) {
            for (uint8_t i = 0; i + 1 < length; i += 2) {
                if (little_endian_read_16(data, i) == ORG_BLUETOOTH_SERVICE_HUMAN_INTERFACE_DEVICE) {
                    return true;
                }
            }
        }
    }
    return false;
}

// In a home with many LE devices the table fills up before the one that is to
// be paired is heard: the weakest that isn't worth pairing makes room. For
// another such one only if that's clearly stronger.
static void discovery_make_room(bool kept, int8_t rssi)
{
    discovery_device_t *weakest = NULL;
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (!device->used) {
            return;
        }
        if (device->is_le && !device->kept && (device->flags & TUNNEL_SCAN_FLAG_PAIRED) == 0 &&
            (weakest == NULL || device->rssi < weakest->rssi)) {
            weakest = device;
        }
    }
    if (weakest != NULL && (kept || rssi >= weakest->rssi + DISCOVERY_STRONGER)) {
        weakest->used = false;
    }
}

// A new entry, or NULL if the table is full.
static discovery_device_t *discovery_add(bool is_le, uint8_t address_type, const uint8_t address[6])
{
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (!device->used) {
            memset(device, 0, sizeof *device);
            device->used         = true;
            device->is_le        = is_le;
            device->address_type = address_type;
            memcpy(device->address, address, BD_ADDR_LEN);
            device->rssi = TUNNEL_RSSI_UNKNOWN;
            bool paired;
            if (is_le) {
                paired = bonds_le_is_bonded(address_type, address);
            } else {
                bond_record_t record;
                paired = bonds_classic_record(address, &record);
                memset(&record, 0, sizeof record); // holds a key
            }
            device->flags = paired ? TUNNEL_SCAN_FLAG_PAIRED : 0;
            return device;
        }
    }
    return NULL;
}

// Keeps a name, cut to DISCOVERY_MAX_NAME bytes without splitting a UTF-8
// character. Names come over the air: only the length is trusted, after
// bounding. Returns whether it's new.
static bool discovery_set_name(discovery_device_t *device, const uint8_t *data, size_t length)
{
    while (length > 0 && data[length - 1] == '\0') {
        length--; // some devices pad with NULs
    }
    length = name_cut(data, length, DISCOVERY_MAX_NAME);
    if (length == 0 ||
        (length == device->name_length && memcmp(device->name, data, length) == 0)) {
        return false;
    }
    memcpy(device->name, data, length);
    device->name_length = (uint8_t)length;
    return true;
}

// A printable copy of the name for the console.
static void discovery_print_name(const discovery_device_t *device, char *out)
{
    size_t count = device->name_length < DISCOVERY_PRINT_NAME ? device->name_length
                                                              : DISCOVERY_PRINT_NAME;
    for (size_t i = 0; i < count; i++) {
        uint8_t c = (uint8_t)device->name[i];
        out[i]    = (c >= 0x20 && c < 0x7F) ? (char)c : '?';
    }
    out[count] = '\0';
}

// Tells the service about a device: when first heard, when its name is
// learned, and then for signal changes (see the constants).
static void discovery_report(discovery_device_t *device, bool name_new)
{
    if (discovery_for != DISCOVERY_FOR_SERVICE) {
        return;
    }
    uint32_t now  = btstack_run_loop_get_time_ms();
    int      step = device->rssi - device->sent_rssi;
    if (step < 0) {
        step = -step;
    }
    bool due = !device->sent || name_new ||
               (step >= DISCOVERY_RSSI_STEP && now - device->sent_ms >= DISCOVERY_RSSI_EVERY_MS);
    if (!due) {
        return;
    }
    device->sent      = true;
    device->sent_rssi = device->rssi;
    device->sent_ms   = now;
    tunnel_scan_result_t result = {
        .transport       = device->is_le ? TUNNEL_TRANSPORT_LE : TUNNEL_TRANSPORT_CLASSIC,
        .address_type    = device->is_le ? device->address_type : 0,
        .rssi            = device->rssi,
        .class_of_device = device->class_of_device,
        .appearance      = device->appearance,
        .flags           = device->flags,
        .name_length     = device->name_length,
        .name            = device->name,
    };
    memcpy(result.address, device->address, BD_ADDR_LEN);
    pairing_scan_result(&result);
}

// =============================================================================
// Helpers: Classic
// =============================================================================

// Asks the next nameless Classic device its name, once the inquiry is over
// (a name request needs the radio the inquiry is using). One at a time.
static void discovery_request_name(void)
{
    if (!discovery_running || discovery_inquiring || discovery_inquiry_due != 0 ||
        discovery_name_pending != NULL) {
        return;
    }
    for (int i = 0; i < DISCOVERY_MAX_DEVICES; i++) {
        discovery_device_t *device = &discovery_devices[i];
        if (!device->used || device->is_le || device->name_asked || device->name_length > 0) {
            continue;
        }
        // Busy (hid_classic asking a connected device's name): tried again
        // when that one completes.
        if (gap_remote_name_request(device->address, device->page_scan_repetition_mode,
                                    device->clock_offset | 0x8000) == ERROR_CODE_SUCCESS) {
            device->name_asked     = true;
            discovery_name_pending = device;
        }
        return;
    }
}

static void discovery_on_inquiry_result(const uint8_t *packet)
{
    bd_addr_t address;
    gap_event_inquiry_result_get_bd_addr(packet, address);
    discovery_device_t *device = discovery_find(address);
    bool                first  = device == NULL;
    if (first) {
        discovery_make_room(true, 0);
        device = discovery_add(false, 0, address);
        if (device == NULL) {
            return;
        }
        device->flags |= TUNNEL_SCAN_FLAG_PAIRING_MODE; // it answered an inquiry
    }
    device->class_of_device           = gap_event_inquiry_result_get_class_of_device(packet);
    device->page_scan_repetition_mode = gap_event_inquiry_result_get_page_scan_repetition_mode(packet);
    device->clock_offset              = gap_event_inquiry_result_get_clock_offset(packet);
    if (gap_event_inquiry_result_get_rssi_available(packet)) {
        device->rssi = (int8_t)gap_event_inquiry_result_get_rssi(packet);
    }
    bool name_new = false;
    if (gap_event_inquiry_result_get_name_available(packet)) {
        name_new = discovery_set_name(device, gap_event_inquiry_result_get_name(packet),
                                      gap_event_inquiry_result_get_name_len(packet));
    }
    if (first) {
        char name[DISCOVERY_PRINT_NAME + 1];
        discovery_print_name(device, name);
        printf("[scan] classic %s  class 0x%06" PRIx32 "  %s\n", bd_addr_to_str(address),
               device->class_of_device, name);
    }
    discovery_report(device, name_new && !first);
    discovery_button_check(device);
}

static void discovery_on_name(const uint8_t *packet)
{
    bd_addr_t address;
    hci_event_remote_name_request_complete_get_bd_addr(packet, address);
    discovery_device_t *device = discovery_name_pending;
    if (device != NULL && memcmp(device->address, address, BD_ADDR_LEN) == 0) {
        discovery_name_pending = NULL;
        if (discovery_running &&
            hci_event_remote_name_request_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            const char *name = hci_event_remote_name_request_complete_get_remote_name(packet);
            if (discovery_set_name(device, (const uint8_t *)name,
                                   strnlen(name, DISCOVERY_MAX_NAME + 1))) {
                char printable[DISCOVERY_PRINT_NAME + 1];
                discovery_print_name(device, printable);
                printf("[scan] classic %s is \"%s\"\n", bd_addr_to_str(address), printable);
                discovery_report(device, true);
            }
        }
    }
    discovery_request_name();
}

// =============================================================================
// Helpers: running
// =============================================================================

// Starts the Classic inquiry, now or as soon as an earlier one has ended.
static void discovery_inquire(uint8_t units)
{
    uint8_t status        = gap_inquiry_start(units);
    discovery_inquiring   = status == ERROR_CODE_SUCCESS;
    discovery_inquiry_due = 0;
    if (status == ERROR_CODE_COMMAND_DISALLOWED && hci_get_state() == HCI_STATE_WORKING) {
        discovery_inquiry_due = units;
        gap_inquiry_stop(); // one stopped before it had begun may be running
        btstack_run_loop_set_timer(&discovery_inquiry_timer, DISCOVERY_INQUIRY_RETRY_MS);
        btstack_run_loop_add_timer(&discovery_inquiry_timer);
    } else if (!discovery_inquiring) {
        printf("[scan] Classic inquiry failed to start (0x%02x); LE only\n", status);
    }
}

static void discovery_on_inquiry_retry(btstack_timer_source_t *timer)
{
    (void)timer;
    discovery_inquire(discovery_inquiry_due);
}

// Stops looking; returns who the scan was for.
static uint8_t discovery_halt(void)
{
    btstack_run_loop_remove_timer(&discovery_timer);
    btstack_run_loop_remove_timer(&discovery_inquiry_timer);
    discovery_inquiry_due = 0;
    discovery_running     = false; // before the inquiry's end, which may come from inside the call
    hid_le_search_changed();
    if (discovery_inquiring) {
        discovery_inquiry_ending = true; // before the call, for the same reason
        if (gap_inquiry_stop() != ERROR_CODE_SUCCESS) {
            discovery_inquiry_ending = false; // no end will be told
        }
        discovery_inquiring = false;
    }
#if BLUETEETH_PC
    // A name request still out keeps the radio paging that device for seconds, and a connection meanwhile is refused
    // with status 0x0c: cancelled here, so the `pair` that follows the scan (discovery_ending) hardly waits.
    if (discovery_name_pending != NULL) {
        discovery_name_ending = true;
        if (hci_can_send_command_packet_now()) {
            hci_send_cmd(&hci_remote_name_request_cancel, discovery_name_pending->address);
        } else {
            printf("[scan] name request not cancelled (the adapter was busy); a connection may wait for it\n");
        }
        discovery_name_pending = NULL;
    }
#endif
    uint8_t was   = discovery_for;
    discovery_for = DISCOVERY_FOR_CONSOLE;
    return was;
}

static void discovery_finish(uint8_t status)
{
    switch (discovery_halt()) {
    case DISCOVERY_FOR_SERVICE:
        pairing_scan_done(status);
        break;
    case DISCOVERY_FOR_BUTTON:
        pairing_button_ended(status);
        break;
    default:
        printf("[scan] done. Pair with: pair <address>\n");
        break;
    }
}

// BOOTSEL: whether to pair this device (see discovery_start_for_button).
static bool discovery_button_wants(const discovery_device_t *device)
{
    if ((device->flags & TUNNEL_SCAN_FLAG_PAIRING_MODE) == 0 ||
        (device->flags & TUNNEL_SCAN_FLAG_PAIRED) != 0) {
        return false;
    }
    if (device->is_le) {
        return device->hid; // only connectable adverts make an entry
    }
    return ((device->class_of_device >> DISCOVERY_MAJOR_SHIFT) & DISCOVERY_MAJOR_MASK) ==
           DISCOVERY_MAJOR_PERIPHERAL;
}

// BOOTSEL: the first device worth pairing stops the scan and is paired.
static void discovery_button_check(const discovery_device_t *device)
{
    if (discovery_for != DISCOVERY_FOR_BUTTON || !discovery_button_wants(device)) {
        return;
    }
    uint8_t   transport    = device->is_le ? TUNNEL_TRANSPORT_LE : TUNNEL_TRANSPORT_CLASSIC;
    uint8_t   address_type = device->is_le ? device->address_type : 0;
    bd_addr_t address;
    memcpy(address, device->address, BD_ADDR_LEN);
    (void)discovery_halt();
    printf("[scan] BOOTSEL: pairing the first device found, %s\n", bd_addr_to_str(address));
    pairing_button_found(transport, address_type, address);
}

static void discovery_on_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    discovery_finish(TUNNEL_SCAN_DONE_TIME_UP);
}

static void discovery_begin(uint8_t inquiry_units, uint32_t duration_ms, uint8_t for_whom)
{
    memset(discovery_devices, 0, sizeof discovery_devices);
    discovery_name_pending = NULL;
    discovery_running      = true;
    discovery_for          = for_whom;
    hid_le_search_changed();

    discovery_inquire(inquiry_units);
    btstack_run_loop_set_timer(&discovery_timer, duration_ms);
    btstack_run_loop_add_timer(&discovery_timer);
}

static void discovery_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                   uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case GAP_EVENT_INQUIRY_RESULT:
        if (discovery_running) {
            discovery_on_inquiry_result(packet);
        }
        break;
    case GAP_EVENT_INQUIRY_COMPLETE:
        discovery_inquiring      = false;
        discovery_inquiry_ending = false;
        discovery_request_name();
        break;
    case HCI_EVENT_REMOTE_NAME_REQUEST_COMPLETE:
        discovery_name_ending = false; // the radio has one at a time
        discovery_on_name(packet);
        break;
    case BTSTACK_EVENT_STATE:
        if (btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
            discovery_inquiry_ending = false;
            discovery_name_ending    = false;
        }
        if (discovery_running && btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
            discovery_inquiring    = false;
            discovery_name_pending = NULL;
            discovery_finish(TUNNEL_SCAN_DONE_RADIO_OFF);
        }
        break;
    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

void discovery_init(void)
{
    // RSSI and extended inquiry results: signal strength, and the names most
    // devices put in their inquiry response.
    hci_set_inquiry_mode(INQUIRY_MODE_RSSI_AND_EIR);
    discovery_hci_registration.callback = &discovery_on_hci_event;
    hci_add_event_handler(&discovery_hci_registration);
    btstack_run_loop_set_timer_handler(&discovery_timer, &discovery_on_timer);
    btstack_run_loop_set_timer_handler(&discovery_inquiry_timer, &discovery_on_inquiry_retry);
}

void discovery_start(void)
{
    if (discovery_running) {
        printf("[scan] already scanning\n");
        return;
    }
    discovery_begin(DISCOVERY_CONSOLE_UNITS, DISCOVERY_CONSOLE_MS, DISCOVERY_FOR_CONSOLE);
    printf("[scan] scanning for about 10 s; put the device in pairing mode now\n");
}

void discovery_start_for_service(uint8_t seconds)
{
    if (discovery_running) {
        discovery_finish(TUNNEL_SCAN_DONE_STOPPED);
    }
    if (hci_get_state() != HCI_STATE_WORKING) {
        pairing_scan_done(TUNNEL_SCAN_DONE_RADIO_OFF);
        return;
    }
    if (seconds == 0) {
        seconds = TUNNEL_SCAN_DEFAULT_SECONDS;
    } else if (seconds > TUNNEL_SCAN_MAX_SECONDS) {
        seconds = TUNNEL_SCAN_MAX_SECONDS;
    }
    unsigned inquiry_s = seconds >= 10 ? seconds - DISCOVERY_NAME_TIME_S : seconds;
    unsigned units     = inquiry_s * 100 / 128;
    if (units < 1) {
        units = 1;
    } else if (units > DISCOVERY_MAX_UNITS) {
        units = DISCOVERY_MAX_UNITS;
    }
    discovery_begin((uint8_t)units, (uint32_t)seconds * 1000u, DISCOVERY_FOR_SERVICE);
    printf("[scan] the window is scanning for %u s\n", (unsigned)seconds);
}

bool discovery_start_for_button(uint8_t seconds)
{
    if (discovery_running) {
        discovery_finish(TUNNEL_SCAN_DONE_STOPPED);
    }
    if (hci_get_state() != HCI_STATE_WORKING || seconds == 0) {
        return false;
    }
    // The whole time is inquiry: names don't matter for picking a device.
    unsigned units = (unsigned)seconds * 100 / 128;
    if (units < 1) {
        units = 1;
    } else if (units > DISCOVERY_MAX_UNITS) {
        units = DISCOVERY_MAX_UNITS;
    }
    discovery_begin((uint8_t)units, (uint32_t)seconds * 1000u, DISCOVERY_FOR_BUTTON);
    return true;
}

void discovery_stop(uint8_t status)
{
    if (discovery_running) {
        discovery_finish(status);
    }
}

bool discovery_active(void)
{
    return discovery_running;
}

bool discovery_ending(void)
{
    return discovery_inquiry_ending || discovery_name_ending;
}

void discovery_on_le_report(uint8_t event_type, uint8_t address_type, const uint8_t address[6],
                            int8_t rssi, const uint8_t *ad_data, uint8_t ad_len)
{
    // Switch 2 controllers say what they are, but not as a name: without one
    // the window would list them among the unknown devices it hides.
    const char         *switch2 = switch2_advert_name(ad_data, ad_len);
    bool                hid     = discovery_ad_is_hid(ad_data, ad_len);
    bool                kept    = hid || switch2 != NULL;
    discovery_device_t *device  = discovery_find(address);
    bool                first   = device == NULL;
    if (first) {
        // Devices that can't be connected to aren't worth listing, and a
        // scan response alone doesn't make an entry.
        if (event_type == DISCOVERY_ADV_SCAN_IND || event_type == DISCOVERY_ADV_NONCONN_IND ||
            event_type == DISCOVERY_SCAN_RSP) {
            return;
        }
        discovery_make_room(kept, rssi);
        device = discovery_add(true, address_type, address);
        if (device == NULL) {
            return;
        }
    } else if (!device->is_le) {
        return; // a dual-mode device already listed from the inquiry
    }
    device->rssi  = rssi;
    device->hid   = device->hid || hid;
    device->kept  = device->kept || kept;
    bool name_new = false;
    ad_context_t context;
    for (ad_iterator_init(&context, ad_len, ad_data); ad_iterator_has_more(&context);
         ad_iterator_next(&context)) {
        uint8_t        type   = ad_iterator_get_data_type(&context);
        const uint8_t *data   = ad_iterator_get_data(&context);
        uint8_t        length = ad_iterator_get_data_len(&context);
        if (type == BLUETOOTH_DATA_TYPE_COMPLETE_LOCAL_NAME ||
            type == BLUETOOTH_DATA_TYPE_SHORTENED_LOCAL_NAME) {
            name_new = discovery_set_name(device, data, length) || name_new;
        } else if (type == BLUETOOTH_DATA_TYPE_FLAGS && length >= 1 &&
                   (data[0] & DISCOVERY_LE_DISCOVERABLE) != 0) {
            device->flags |= TUNNEL_SCAN_FLAG_PAIRING_MODE;
        } else if (type == BLUETOOTH_DATA_TYPE_APPEARANCE && length >= 2) {
            device->appearance = little_endian_read_16(data, 0);
        }
    }
    if (switch2 != NULL) {
        name_new = discovery_set_name(device, (const uint8_t *)switch2, strlen(switch2)) || name_new;
    }
    if (first || name_new) {
        char name[DISCOVERY_PRINT_NAME + 1];
        discovery_print_name(device, name);
        printf("[scan] le      %s  %-6s  %4d dBm  %s\n", bd_addr_to_str(address),
               address_type == BD_ADDR_TYPE_LE_PUBLIC ? "public" : "random", rssi, name);
    }
    discovery_report(device, name_new && !first);
    discovery_button_check(device);
}

bool discovery_lookup(const uint8_t address[6], bool *is_le, uint8_t *address_type)
{
    const discovery_device_t *device = discovery_find(address);
    if (device == NULL) {
        return false;
    }
    *is_le        = device->is_le;
    *address_type = device->address_type;
    return true;
}
