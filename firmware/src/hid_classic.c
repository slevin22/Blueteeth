/*
 * Classic Bluetooth HID host. See hid_classic.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "hid_classic.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "report_log.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    HID_CLASSIC_DESCRIPTOR_STORAGE = 4096, // report descriptors of all devices (5 × ~800 bytes)
    HID_CLASSIC_MAX_LINKS          = 6,    // matches MAX_NR_HCI_CONNECTIONS
};

// Legacy (pre-2.1) devices that ask for a PIN almost always expect this one.
static const char HID_CLASSIC_LEGACY_PIN[] = "0000";

// Report mode gives full reports; boot mode is the fallback for devices
// that don't support it.
static const hid_protocol_mode_t HID_CLASSIC_PROTOCOL =
    HID_PROTOCOL_MODE_REPORT_WITH_FALLBACK_TO_BOOT;

// =============================================================================
// Types and state
// =============================================================================

// One ACL link, tracked to tell a stored-key reconnection from a new pairing.
typedef struct {
    bool             used;
    hci_con_handle_t handle;
    bd_addr_t        address;
    bool             paired_now;
} hid_classic_link_t;

static uint8_t            hid_classic_descriptors[HID_CLASSIC_DESCRIPTOR_STORAGE];
static hid_classic_link_t hid_classic_links[HID_CLASSIC_MAX_LINKS];
static int                hid_classic_open;
static btstack_packet_callback_registration_t hid_classic_hci_registration;

// =============================================================================
// Helpers: link table
// =============================================================================

static hid_classic_link_t *hid_classic_link_by_handle(hci_con_handle_t handle)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        if (hid_classic_links[i].used && hid_classic_links[i].handle == handle) {
            return &hid_classic_links[i];
        }
    }
    return NULL;
}

static hid_classic_link_t *hid_classic_link_by_address(const bd_addr_t address)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        if (hid_classic_links[i].used &&
            memcmp(hid_classic_links[i].address, address, BD_ADDR_LEN) == 0) {
            return &hid_classic_links[i];
        }
    }
    return NULL;
}

static void hid_classic_link_add(hci_con_handle_t handle, const bd_addr_t address)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        hid_classic_link_t *link = &hid_classic_links[i];
        if (!link->used) {
            link->used       = true;
            link->handle     = handle;
            link->paired_now = false;
            memcpy(link->address, address, BD_ADDR_LEN);
            return;
        }
    }
}

static void hid_classic_mark_pairing(const bd_addr_t address)
{
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL) {
        link->paired_now = true;
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void hid_classic_on_encryption(const uint8_t *packet)
{
    hci_con_handle_t    handle = hci_event_encryption_change_get_connection_handle(packet);
    hid_classic_link_t *link   = hid_classic_link_by_handle(handle);
    if (link == NULL) {
        return; // an LE link; hid_le reports those
    }
    if (hci_event_encryption_change_get_status(packet) != ERROR_CODE_SUCCESS ||
        !hci_event_encryption_change_get_encryption_enabled(packet)) {
        printf("[classic] %s: encryption failed (status 0x%02x)\n", bd_addr_to_str(link->address),
               hci_event_encryption_change_get_status(packet));
        return;
    }
    printf("[classic] %s: encrypted %s\n", bd_addr_to_str(link->address),
           link->paired_now ? "after a NEW pairing" : "with a STORED link key (no pairing)");
}

static void hid_classic_on_mode_change(const uint8_t *packet)
{
    hid_classic_link_t *link = hid_classic_link_by_handle(hci_event_mode_change_get_handle(packet));
    if (link == NULL) {
        return;
    }
    // Mode 0 = active, 2 = sniff; interval in 0.625 ms slots (Core 5.3,
    // Vol 4, Part E, 7.7.20). In sniff the device can only send once per
    // interval, so it bounds the report rate.
    uint8_t  mode     = hci_event_mode_change_get_mode(packet);
    uint16_t interval = hci_event_mode_change_get_interval(packet);
    printf("[classic] %s: %s mode, interval %u.%03u ms\n", bd_addr_to_str(link->address),
           mode == 0 ? "active" : (mode == 2 ? "sniff" : "other"),
           (unsigned)(interval * 625 / 1000), (unsigned)(interval * 625 % 1000));
}

static void hid_classic_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                     uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }

    bd_addr_t address;
    switch (hci_event_packet_get_type(packet)) {
    case HCI_EVENT_CONNECTION_COMPLETE:
        if (hci_event_connection_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            hci_event_connection_complete_get_bd_addr(packet, address);
            hid_classic_link_add(hci_event_connection_complete_get_connection_handle(packet),
                                 address);
        }
        break;

    case HCI_EVENT_PIN_CODE_REQUEST:
        hci_event_pin_code_request_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        printf("[classic] %s asked for a legacy PIN; answering %s\n", bd_addr_to_str(address),
               HID_CLASSIC_LEGACY_PIN);
        gap_pin_code_response(address, HID_CLASSIC_LEGACY_PIN);
        break;

    case HCI_EVENT_USER_CONFIRMATION_REQUEST:
        // Accepted automatically (gap_ssp_set_auto_accept); just note it.
        hci_event_user_confirmation_request_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        break;

    case HCI_EVENT_USER_PASSKEY_NOTIFICATION:
        hci_event_user_passkey_notification_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        printf("[classic] type %06" PRIu32 " on the keyboard, then press Enter\n",
               hci_event_user_passkey_notification_get_numeric_value(packet));
        break;

    case HCI_EVENT_SIMPLE_PAIRING_COMPLETE:
        hci_event_simple_pairing_complete_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        printf("[classic] %s: pairing %s (status 0x%02x)\n", bd_addr_to_str(address),
               hci_event_simple_pairing_complete_get_status(packet) == ERROR_CODE_SUCCESS
                   ? "complete"
                   : "failed",
               hci_event_simple_pairing_complete_get_status(packet));
        break;

    case HCI_EVENT_ENCRYPTION_CHANGE:
        hid_classic_on_encryption(packet);
        break;

    case HCI_EVENT_MODE_CHANGE:
        hid_classic_on_mode_change(packet);
        break;

    case HCI_EVENT_DISCONNECTION_COMPLETE: {
        hid_classic_link_t *link = hid_classic_link_by_handle(
            hci_event_disconnection_complete_get_connection_handle(packet));
        if (link != NULL) {
            link->used = false;
        }
        break;
    }

    default:
        break;
    }
}

static void hid_classic_on_hid_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                     uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_HID_META) {
        return;
    }

    bd_addr_t address;
    uint16_t  cid;
    uint8_t   status;
    switch (hci_event_hid_meta_get_subevent_code(packet)) {
    case HID_SUBEVENT_INCOMING_CONNECTION:
        hid_subevent_incoming_connection_get_address(packet, address);
        printf("[classic] %s is connecting; accepting\n", bd_addr_to_str(address));
        hid_host_accept_connection(hid_subevent_incoming_connection_get_hid_cid(packet),
                                   HID_CLASSIC_PROTOCOL);
        break;

    case HID_SUBEVENT_CONNECTION_OPENED:
        hid_subevent_connection_opened_get_bd_addr(packet, address);
        status = hid_subevent_connection_opened_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[classic] %s: HID connection failed (status 0x%02x)\n", bd_addr_to_str(address),
                   status);
            break;
        }
        hid_classic_open++;
        printf("[classic] %s: HID connected (%s, id %u)\n", bd_addr_to_str(address),
               hid_subevent_connection_opened_get_incoming(packet) ? "device reconnected"
                                                                   : "we connected",
               (unsigned)hid_subevent_connection_opened_get_hid_cid(packet));
        break;

    case HID_SUBEVENT_DESCRIPTOR_AVAILABLE:
        cid = hid_subevent_descriptor_available_get_hid_cid(packet);
        printf("[classic] id %u: report descriptor %u bytes (status 0x%02x)\n", (unsigned)cid,
               (unsigned)hid_descriptor_storage_get_descriptor_len(cid),
               hid_subevent_descriptor_available_get_status(packet));
        break;

    case HID_SUBEVENT_REPORT:
        report_log_report("classic", hid_subevent_report_get_hid_cid(packet),
                          hid_subevent_report_get_report(packet),
                          hid_subevent_report_get_report_len(packet));
        break;

    case HID_SUBEVENT_CONNECTION_CLOSED:
        cid = hid_subevent_connection_closed_get_hid_cid(packet);
        if (hid_classic_open > 0) {
            hid_classic_open--;
        }
        report_log_forget("classic", cid);
        printf("[classic] id %u: HID disconnected\n", (unsigned)cid);
        break;

    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

void hid_classic_init(void)
{
    hid_host_init(hid_classic_descriptors, sizeof hid_classic_descriptors);
    hid_host_register_packet_handler(&hid_classic_on_hid_event);

    // Keyboards show a passkey for the user to type; mice and controllers
    // fall back to Just Works. Bond so the link key is stored.
    gap_ssp_set_io_capability(SSP_IO_CAPABILITY_DISPLAY_ONLY);
    gap_ssp_set_authentication_requirement(
        SSP_IO_AUTHREQ_MITM_PROTECTION_NOT_REQUIRED_GENERAL_BONDING);
    gap_ssp_set_auto_accept(1);

    // As in BTstack's hid_host_demo: be central, allow sniff for battery life.
    hci_set_master_slave_policy(HCI_ROLE_MASTER);
    gap_set_default_link_policy_settings(LM_LINK_POLICY_ENABLE_SNIFF_MODE |
                                         LM_LINK_POLICY_ENABLE_ROLE_SWITCH);

    // Page scan on, so bonded devices can reconnect to us.
    gap_connectable_control(1);

    hid_classic_hci_registration.callback = &hid_classic_on_hci_event;
    hci_add_event_handler(&hid_classic_hci_registration);
}

void hid_classic_pair(const uint8_t address[6])
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    uint16_t cid    = 0;
    uint8_t  status = hid_host_connect(target, HID_CLASSIC_PROTOCOL, &cid);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[classic] can't start connecting to %s (status 0x%02x)\n", bd_addr_to_str(target),
               status);
        return;
    }
    printf("[classic] connecting to %s (id %u)...\n", bd_addr_to_str(target), (unsigned)cid);
}

int hid_classic_connected_count(void)
{
    return hid_classic_open;
}
