/*
 * BLE HID host. See hid_le.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "hid_le.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if BLUETEETH_AUDIO
#include "audio.h"
#endif
#include "bonds.h"
#include "btstack.h"
#include "discovery.h"
#include "hid_kind.h"
#include "hid_trace.h"
#include "node_settings.h"
#include "out_queue.h"
#include "pairing.h"
#include "report_log.h"
#include "room.h"
#include "switch2.h"
#include "tunnel_node.h"
#include "tv_node.h"
#if BLUETEETH_PC
#include "pc_connect.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    HID_LE_DESCRIPTOR_STORAGE = 6144, // report descriptors of all devices (8 × ~750 bytes)
    HID_LE_MAX_LINKS          = 9,    // matches MAX_NR_HCI_CONNECTIONS
    // Name bytes kept: the tunnel's 64, plus room for tunnel_node to see
    // where a cut-off UTF-8 character starts.
    HID_LE_NAME_MAX = 68,

    // Scan continuously (window == interval), in 0.625 ms units:
    // 48 = 30 ms (Core 5.3, Vol 4, Part E, 7.8.10). The ESP32 scans 30 ms of
    // every 100 ms, to leave its one radio more time for the links.
#if BLUETEETH_ESP32
    HID_LE_SCAN_INTERVAL = 160,
#else
    HID_LE_SCAN_INTERVAL = 48,
#endif
    HID_LE_SCAN_WINDOW = 48,
    // While a device on the node plays over Wi-Fi: 30 ms of every 100 ms. On
    // the ESP32, where scanning takes time from both links, 20 of every 130:
    // much less, and a controller that calls for under half a second is missed.
#if BLUETEETH_ESP32
    HID_LE_SCAN_INTERVAL_LIGHT = 208,
    HID_LE_SCAN_WINDOW_LIGHT   = 32,
#else
    HID_LE_SCAN_INTERVAL_LIGHT = 160,
    HID_LE_SCAN_WINDOW_LIGHT   = HID_LE_SCAN_WINDOW,
#endif
    // While input flows from it: 20 ms of every second. Scanning was most of
    // what held Wi-Fi up then (docs/wifi-latency.md).
    HID_LE_SCAN_INTERVAL_RARE = 1600,
    HID_LE_SCAN_WINDOW_RARE   = 32,
    HID_LE_SCAN_PASSIVE = 0,
    HID_LE_SCAN_ACTIVE  = 1, // also asks each device for its scan response, which has names
    HID_LE_SCAN_FILTER = 0, // accept all advertisements

    // Give up a connection attempt the device doesn't answer.
    HID_LE_CONNECT_TIMEOUT_MS = 10000,
    // A cancelled attempt ends with an event; without one it's taken as ended.
    HID_LE_CANCEL_TIMEOUT_MS = 1000,

    // GET_REPORT: Report characteristics remembered per link, and the
    // largest report read (an attribute's longest value, Core 5.3, Vol 3,
    // Part F, 3.2.9).
    HID_LE_MAX_REPORTS = 16,
    HID_LE_MAX_GET     = 512,
};

// GET_REPORT steps. BTstack's hids_host has a GET_REPORT, but its answer
// looks like a notification, and an ATT error leaves the client stuck so it
// never sends output reports again; so the node reads the characteristic
// itself. The report handles aren't exposed by hids_host, so the first
// request finds them: Report characteristics, then their Report Reference
// descriptors (HOGP 1.0, 4.8; HIDS 1.0, 3.4.1).
typedef enum {
    HID_LE_GET_IDLE = 0,
    HID_LE_GET_FINDING_REPORTS,
    HID_LE_GET_FINDING_REFERENCES,
    HID_LE_GET_READING,
} hid_le_get_step_t;

typedef struct {
    uint16_t value_handle;
    uint16_t end_handle;
    uint8_t  report_id;
    uint8_t  report_type; // 0 until its Report Reference is read
} hid_le_report_t;

// Top two bits of a resolvable private address are 0b01 (Core 5.3, Vol 6,
// Part B, 1.3.2.2).
enum {
    HID_LE_ADDRESS_SUBTYPE_MASK = 0xC0,
    HID_LE_RESOLVABLE_PRIVATE   = 0x40,
    HID_LE_STATIC_RANDOM        = 0xC0, // top two bits 0b11 (Core 5.3, Vol 6, Part B, 1.3.2.1)
};

// Legacy advertising event type for ADV_DIRECT_IND (Core 5.3, Vol 4, Part E,
// 7.7.65.2): the controller reports only those directed at us. And for one
// nothing can connect to.
enum { HID_LE_ADV_DIRECT_IND = 1, HID_LE_ADV_NONCONN_IND = 3 };

// Leave the radio more time to hear devices that call (docs/pc-adapter-plan.md
// §15): idle mice and keyboards get a slower connection, and names are asked
// for during a search only. For a PC's own adapter, which otherwise hears a
// tenth of it with two devices connected.
#ifndef HID_LE_SPARES_RADIO
#if BLUETEETH_PC
#define HID_LE_SPARES_RADIO 1
#else
#define HID_LE_SPARES_RADIO 0
#endif
#endif

#if HID_LE_SPARES_RADIO
enum {
    HID_LE_REST_AFTER_MS = 30000, // without input
    HID_LE_REST_LOOK_MS  = 1000,
    HID_LE_REST_INTERVAL = 24, // 30 ms, in 1.25 ms units; most have 7.5 ms in use
    HID_LE_WAKE_TRIES    = 5,
};
#endif

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool              used;
    hci_con_handle_t  handle;
    uint8_t           address_type;
    bd_addr_t         address;
    bool              paired_now;
    bool              switch2; // a Switch 2 controller: switch2.c runs it
    uint16_t          hids_cid;
    bool              hid_waiting; // encrypted, waiting its turn to start HID
    tunnel_node_ids_t ids;         // from the Device Information Service, if it has one
    char              name[HID_LE_NAME_MAX + 1]; // GAP Device Name, if readable
    uint16_t          name_handle;               // set while a long read of the name is due
    // GET_REPORT (see hid_le_get_step_t).
    hid_le_get_step_t get_step;
    bool              reports_known;
    uint8_t           report_count;
    hid_le_report_t   reports[HID_LE_MAX_REPORTS];
    uint8_t           get_type;
    uint8_t           get_id;
    uint16_t          get_length;
    uint8_t           get_buffer[HID_LE_MAX_GET];
    out_queue_t      *out; // reports for the device: its own of hid_le_queues
#if HID_LE_SPARES_RADIO
    bool     may_rest; // a mouse or keyboard that took the slower connection, or hasn't been asked
    bool     resting;  // asked to
    uint8_t  wakes;    // times left to ask for the faster one again
    uint32_t input_ms; // the last input
    uint16_t interval, latency, timeout;                // now
    uint16_t use_interval, use_latency, use_timeout;    // in use
#endif
} hid_le_link_t;

static uint8_t                                hid_le_descriptors[HID_LE_DESCRIPTOR_STORAGE];
static hid_le_link_t                          hid_le_links[HID_LE_MAX_LINKS];
#if BLUETEETH_ESP32
// Not static: its memory for that is full (docs/esp32.md). Allocated once, at
// start-up, and never freed.
static out_queue_t *hid_le_queues;
#else
static out_queue_t hid_le_queues[HID_LE_MAX_LINKS];
#endif
static bool                                   hid_le_radio_working;
static bool                                   hid_le_connecting;
static bool                                   hid_le_connecting_switch2;
// An attempt was cancelled and its end hasn't come yet. BTstack takes a new
// one at once, but then never sends the cancel, or forgets to clear the old
// one away, and refuses that device from then on.
static bool                                   hid_le_cancelling;
static bd_addr_t                              hid_le_connecting_address;
// `pair` is waiting for this device's connection: its old bond goes when the link is up, so an attempt that never
// connects (or is refused) leaves the bond as it was. Cleared whenever the attempt ends.
static bool                                   hid_le_fresh;
static uint8_t                                hid_le_fresh_type;
static bd_addr_t                              hid_le_fresh_address;
static btstack_timer_source_t                 hid_le_connect_timer;
static btstack_packet_callback_registration_t hid_le_hci_registration;
static btstack_packet_callback_registration_t hid_le_sm_registration;

// The link whose HID client is starting, or HCI_CON_HANDLE_INVALID. Only one
// at a time: BTstack's hids_host gives each starting client the storage
// after the descriptors read so far, so two reading at once are given the
// same place and overwrite each other's descriptors (seen on hardware when
// two devices reconnected together, 2026-12-15).
static hci_con_handle_t hid_le_hid_starting = HCI_CON_HANDLE_INVALID;
// A private address advertising directed at us, being looked up among the
// bonds: if it isn't one, it's an unknown device (§17).
static bool      hid_le_directed_lookup;
static bd_addr_t hid_le_directed_address;

// =============================================================================
// Helpers: link table
// =============================================================================

static hid_le_link_t *hid_le_link_by_handle(hci_con_handle_t handle)
{
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        if (hid_le_links[i].used && hid_le_links[i].handle == handle) {
            return &hid_le_links[i];
        }
    }
    return NULL;
}

static hid_le_link_t *hid_le_link_by_hids_cid(uint16_t hids_cid)
{
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        if (hid_le_links[i].used && hid_le_links[i].hids_cid == hids_cid) {
            return &hid_le_links[i];
        }
    }
    return NULL;
}

static bool hid_le_is_connected(const uint8_t address[6])
{
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        if (hid_le_links[i].used && memcmp(hid_le_links[i].address, address, BD_ADDR_LEN) == 0) {
            return true;
        }
    }
    return false;
}

static hid_le_link_t *hid_le_link_add(hci_con_handle_t handle, uint8_t address_type,
                                      const bd_addr_t address)
{
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        hid_le_link_t *link = &hid_le_links[i];
        if (!link->used) {
            memset(link, 0, sizeof *link);
            link->used         = true;
            link->handle       = handle;
            link->address_type = address_type;
            memcpy(link->address, address, BD_ADDR_LEN);
            link->out = &hid_le_queues[i];
            out_queue_init(link->out);
            return link;
        }
    }
    return NULL;
}

static hid_le_scan_t hid_le_scan_level = HID_LE_SCAN_FULL; // see hid_le_scan_at()

static void hid_le_hid_started(hci_con_handle_t handle);
static void hid_le_on_connect_timeout(btstack_timer_source_t *timer);
static void hid_le_read_name(hid_le_link_t *link);

// =============================================================================
// Helpers: scanning and connecting
// =============================================================================

// Interval and window of each level.
static const uint16_t HID_LE_SCAN_LEVELS[][2] = {
    [HID_LE_SCAN_FULL]  = {HID_LE_SCAN_INTERVAL, HID_LE_SCAN_WINDOW},
    [HID_LE_SCAN_LIGHT] = {HID_LE_SCAN_INTERVAL_LIGHT, HID_LE_SCAN_WINDOW_LIGHT},
    [HID_LE_SCAN_RARE]  = {HID_LE_SCAN_INTERVAL_RARE, HID_LE_SCAN_WINDOW_RARE},
};
static bool hid_le_scan_on; // asked of BTstack, which pauses it by itself while it connects

static void hid_le_set_scan(void)
{
#if HID_LE_SPARES_RADIO
    uint8_t type = discovery_active() ? HID_LE_SCAN_ACTIVE : HID_LE_SCAN_PASSIVE;
#else
    uint8_t type = HID_LE_SCAN_ACTIVE;
#endif
    gap_set_scan_params(type, HID_LE_SCAN_LEVELS[hid_le_scan_level][0],
                        HID_LE_SCAN_LEVELS[hid_le_scan_level][1], HID_LE_SCAN_FILTER);
}

static void hid_le_start_scan(void)
{
    hid_le_set_scan();
    gap_start_scan();
    hid_le_scan_on = true;
}

bool hid_le_pause_scan(bool pause)
{
#if BLUETEETH_PC
    if (pause) {
        pc_connect_wait_stop(); // the standing connect; it starts again after
    }
#endif
    if (hid_le_connecting || hid_le_scan_on != pause) {
        return false;
    }
    if (pause) {
        gap_stop_scan();
        hid_le_scan_on = false;
    } else {
        hid_le_start_scan();
    }
    return true;
}

bool hid_le_scanning(uint16_t *interval, uint16_t *window)
{
    *interval = HID_LE_SCAN_LEVELS[hid_le_scan_level][0];
    *window   = HID_LE_SCAN_LEVELS[hid_le_scan_level][1];
    return hid_le_scan_on;
}

// =============================================================================
// Helpers: sparing the radio
// =============================================================================

#if HID_LE_SPARES_RADIO
static btstack_timer_source_t hid_le_rest_timer;
static bool                   hid_le_rest_looking;

// Asks for the connection as it was in use.
static void hid_le_wake(hid_le_link_t *link)
{
    link->wakes--;
    gap_update_connection_parameters(link->handle, link->use_interval, link->use_interval,
                                     link->use_latency, link->use_timeout);
}

static void hid_le_rest(hid_le_link_t *link)
{
    link->use_interval = link->interval;
    link->use_latency  = link->latency;
    link->use_timeout  = link->timeout;
    link->resting      = true;
    // The device may sleep as long as before, and no longer.
    unsigned sleeps  = link->interval * (link->latency + 1u) / HID_LE_REST_INTERVAL;
    uint16_t latency = (uint16_t)(sleeps > 0 ? sleeps - 1 : 0);
    gap_update_connection_parameters(link->handle, HID_LE_REST_INTERVAL, HID_LE_REST_INTERVAL,
                                     latency, link->timeout);
}

static void hid_le_rest_look(btstack_timer_source_t *timer)
{
    bool any = false;
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        hid_le_link_t *link = &hid_le_links[i];
        if (!link->used || !link->may_rest) {
            continue;
        }
        any = true;
        if (link->resting) {
            continue;
        }
        if (link->wakes > 0 && link->interval == HID_LE_REST_INTERVAL) {
            hid_le_wake(link); // refused, as while the radio still made it slower
        } else if (link->interval > 0 && link->interval < HID_LE_REST_INTERVAL &&
                   btstack_run_loop_get_time_ms() - link->input_ms >= HID_LE_REST_AFTER_MS) {
            hid_le_rest(link);
        }
    }
    hid_le_rest_looking = any;
    if (any) {
        btstack_run_loop_set_timer(timer, HID_LE_REST_LOOK_MS);
        btstack_run_loop_add_timer(timer);
    }
}

// Only mice and keyboards: a controller held still sends nothing either, and
// must not lag.
static void hid_le_rest_begin(hid_le_link_t *link, const uint8_t *descriptor, uint16_t length)
{
    hid_kind_t kind = hid_kind_classify(descriptor, length, link->ids.source, link->ids.vendor_id);
    link->may_rest  = kind == HID_KIND_MOUSE || kind == HID_KIND_KEYBOARD;
    link->resting   = false;
    link->wakes     = 0;
    link->input_ms  = btstack_run_loop_get_time_ms();
    if (link->may_rest && !hid_le_rest_looking) {
        hid_le_rest_looking = true;
        btstack_run_loop_set_timer_handler(&hid_le_rest_timer, &hid_le_rest_look);
        btstack_run_loop_set_timer(&hid_le_rest_timer, HID_LE_REST_LOOK_MS);
        btstack_run_loop_add_timer(&hid_le_rest_timer);
    }
}

static void hid_le_rest_input(uint16_t cid)
{
    hid_le_link_t *link = hid_le_link_by_hids_cid(cid);
    if (link == NULL) {
        return;
    }
    link->input_ms = btstack_run_loop_get_time_ms();
    if (link->resting) {
        link->resting = false;
        link->wakes   = HID_LE_WAKE_TRIES;
        hid_le_wake(link);
    }
}

// The connection's timing is now this (`status` 0), or stayed as it was.
static void hid_le_rest_updated(hid_le_link_t *link, uint8_t status, uint16_t interval,
                                uint16_t latency, uint16_t timeout)
{
    if (status == ERROR_CODE_SUCCESS) {
        link->interval = interval;
        link->latency  = latency;
        link->timeout  = timeout;
    }
    if (link->resting && link->interval != HID_LE_REST_INTERVAL) {
        // The device refused, or asked for its own back: left alone from now on.
        link->resting  = false;
        link->may_rest = false;
    }
}
#endif

// Returns the Bluetooth status of starting the connection (0: connecting).
static uint8_t hid_le_connect(uint8_t address_type, const uint8_t address[6], bool switch2,
                              const char *why)
{
    if (hid_le_connecting || hid_le_cancelling) {
        printf("[le] busy connecting to %s; try again shortly\n",
               bd_addr_to_str(hid_le_connecting_address));
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
#if BLUETEETH_PC
    if (pc_connect_ignores((bd_addr_type_t)address_type, address)) {
        return ERROR_CODE_COMMAND_DISALLOWED; // a test switch: keep scanning, answer nothing
    }
    pc_connect_wait_stop(); // the standing connect would block a connection of ours; it starts again after
#endif
    if (tv_node_busy()) {
        return ERROR_CODE_COMMAND_DISALLOWED; // for a moment: the controller would see the wrong address
    }
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);

    gap_stop_scan();
    hid_le_scan_on = false;
#if BLUETEETH_PC
    // The PC node connects by the method chosen at run time (firmware/pc/pc_connect.c).
    uint8_t status = pc_connect_start((bd_addr_type_t)address_type, target);
#else
    uint8_t status = gap_connect(target, (bd_addr_type_t)address_type);
#endif
    if (status != ERROR_CODE_SUCCESS) {
        printf("[le] can't connect to %s (status 0x%02x)\n", bd_addr_to_str(target), status);
        hid_le_start_scan();
        return status;
    }
    hid_le_connecting         = true;
    hid_le_connecting_switch2 = switch2;
    memcpy(hid_le_connecting_address, target, BD_ADDR_LEN);
#if BLUETEETH_PC
    btstack_run_loop_set_timer(&hid_le_connect_timer, pc_connect_limit_ms());
#else
    btstack_run_loop_set_timer(&hid_le_connect_timer, HID_LE_CONNECT_TIMEOUT_MS);
#endif
    btstack_run_loop_set_timer_handler(&hid_le_connect_timer, &hid_le_on_connect_timeout);
    btstack_run_loop_add_timer(&hid_le_connect_timer);
    printf("[le] %s %s...\n", why, bd_addr_to_str(target));
    return ERROR_CODE_SUCCESS;
}

// The cancelled attempt has ended: another may start.
static void hid_le_cancel_ended(void)
{
    btstack_run_loop_remove_timer(&hid_le_connect_timer);
    hid_le_cancelling = false;
}

static void hid_le_on_cancel_timeout(btstack_timer_source_t *timer)
{
    (void)timer;
    hid_le_cancel_ended();
    room_le_idle();
}

// Ends the attempt under way. A connection that completes anyway is still
// handled.
static void hid_le_cancel(void)
{
    btstack_run_loop_remove_timer(&hid_le_connect_timer);
    hid_le_connecting = false;
    hid_le_fresh      = false;
    hid_le_cancelling = true;
    btstack_run_loop_set_timer_handler(&hid_le_connect_timer, &hid_le_on_cancel_timeout);
    btstack_run_loop_set_timer(&hid_le_connect_timer, HID_LE_CANCEL_TIMEOUT_MS);
    btstack_run_loop_add_timer(&hid_le_connect_timer);
    gap_connect_cancel(); // its end may come from inside this call
    hid_le_start_scan();
}

static void hid_le_on_connect_timeout(btstack_timer_source_t *timer)
{
    (void)timer;
    printf("[le] %s didn't answer; cancelling\n", bd_addr_to_str(hid_le_connecting_address));
    hid_le_cancel();
    pairing_failed(hid_le_connecting_address, ERROR_CODE_PAGE_TIMEOUT); // didn't answer
    room_le_connect_result(hid_le_connecting_address, ERROR_CODE_PAGE_TIMEOUT);
}

// Connects to a device this node may take by itself (first come): not over
// the device limit, and not one it's leaving alone after a handoff.
static void hid_le_connect_own(uint8_t address_type, const uint8_t address[6],
                               const uint8_t identity[6], bool switch2, const char *why)
{
    if (hid_le_connecting || hid_le_cancelling || !node_settings_device_allowed() ||
        room_refusing(TUNNEL_TRANSPORT_LE, identity)) {
        return;
    }
    // Being paired: only the pairing connects to it, or its old bond would
    // be used.
    if (pairing_expects(address) || pairing_expects(identity)) {
        return;
    }
#if BLUETEETH_PC
    if (pc_connect_wait_covers(address_type, address)) {
        return; // the standing connect is waiting for this device already
    }
#endif
    hid_le_connect(address_type, address, switch2, why);
}

// An LE device that isn't bonded here advertises directed at this node: it
// wants to connect. Refused (ignored), as before, unless the owner is asked
// (§17); allowed, pairing.c pairs it as PAIR would.
static void hid_le_unknown_directed(uint8_t address_type, const uint8_t address[6])
{
    tunnel_unknown_device_t device = {
        .transport    = TUNNEL_TRANSPORT_LE,
        .address_type = address_type,
    };
    memcpy(device.address, address, BD_ADDR_LEN);
    (void)pairing_unknown_ask(&device); // false: ignored, as unknown devices always were
}

static void hid_le_on_advertisement(const uint8_t *packet)
{
    bd_addr_t address;
    gap_event_advertising_report_get_address(packet, address);
    uint8_t address_type = gap_event_advertising_report_get_address_type(packet);
    uint8_t event_type   = gap_event_advertising_report_get_advertising_event_type(packet);
    int8_t  rssi         = (int8_t)gap_event_advertising_report_get_rssi(packet);

    if (discovery_active()) {
        discovery_on_le_report(event_type, address_type, address, rssi,
                               gap_event_advertising_report_get_data(packet),
                               gap_event_advertising_report_get_data_length(packet));
    }
#if BLUETEETH_AUDIO
    audio_on_advert(address, address_type == BD_ADDR_TYPE_LE_PUBLIC, rssi,
                    gap_event_advertising_report_get_data(packet),
                    gap_event_advertising_report_get_data_length(packet));
#endif
    if (hid_le_is_connected(address)) {
        return;
    }
    if (event_type == HID_LE_ADV_NONCONN_IND) {
        return; // another node waking a console (switch2_wake.c), or a beacon
    }
    // Mode 1 (room.h): bonded devices are reported, and connected only when
    // the service says so. Otherwise first come, as before.
    bool    decides = room_service_decides();
    uint8_t kind    = event_type == HID_LE_ADV_DIRECT_IND ? TUNNEL_ADV_DIRECTED : TUNNEL_ADV_UNDIRECTED;

    bool connect_switch2 = false;
    if (switch2_on_advertisement(
            address_type, address, gap_event_advertising_report_get_data(packet),
            gap_event_advertising_report_get_data_length(packet), rssi, &connect_switch2)) {
        if (connect_switch2 && decides) {
            room_le_heard(address_type, address, address_type, address, rssi, TUNNEL_ADV_SWITCH2,
                          true);
        } else if (connect_switch2) {
            hid_le_connect_own(address_type, address, address, true,
                               "Switch 2 controller advertising; connecting to");
        }
        return;
    }
    if (bonds_le_is_bonded(address_type, address)) {
        if (decides) {
            room_le_heard(address_type, address, address_type, address, rssi, kind, false);
        } else {
            hid_le_connect_own(address_type, address, address, false,
                               "bonded device advertising; connecting to");
        }
        return;
    }
    // A private address can't be matched directly; ask the Security Manager
    // to resolve it against our bonds' IRKs. Success arrives as
    // SM_EVENT_IDENTITY_RESOLVING_SUCCEEDED.
    bool resolvable = address_type == BD_ADDR_TYPE_LE_RANDOM &&
                      (address[0] & HID_LE_ADDRESS_SUBTYPE_MASK) == HID_LE_RESOLVABLE_PRIVATE;
    if (!resolvable || bonds_le_count() == 0) {
        if (kind == TUNNEL_ADV_DIRECTED) {
            hid_le_unknown_directed(address_type, address);
        }
        return;
    }
    if (decides ? room_le_heard_private(address_type, address, rssi, kind)
                : (hid_le_connecting || !node_settings_device_allowed())) {
        return; // reported already (known private address), or can't connect anyway
    }
    hid_le_directed_lookup = kind == TUNNEL_ADV_DIRECTED;
    memcpy(hid_le_directed_address, address, BD_ADDR_LEN);
    sm_address_resolution_lookup(address_type, address);
}

// Whether the connected device is the one `pair` named: by its address, or by its bond if the radio
// gave its identity for a private address.
static bool hid_le_is_fresh(uint8_t address_type, const uint8_t address[6])
{
    if (memcmp(address, hid_le_fresh_address, BD_ADDR_LEN) == 0) {
        return true;
    }
    int bond = bonds_le_lookup(address_type, address);
    return bond >= 0 && bond == bonds_le_lookup(hid_le_fresh_type, hid_le_fresh_address);
}

static void hid_le_on_connection_complete(const uint8_t *packet)
{
    if (gap_subevent_le_connection_complete_get_status(packet) == ERROR_CODE_SUCCESS &&
        gap_subevent_le_connection_complete_get_role(packet) != HCI_ROLE_MASTER) {
        return; // a TV box's (tv_node.c)
    }
#if BLUETEETH_PC
    // The PC node's standing connect (pc_connect.c): its end by our own cancel isn't a failed connection, and its
    // success is a connection to a bonded device that this module didn't start.
    bool from_wait = false;
    if (pc_connect_wait_event(packet, &from_wait)) {
        return;
    }
    if (from_wait) {
        gap_subevent_le_connection_complete_get_peer_address(packet, hid_le_connecting_address);
        hid_le_connecting_switch2 = false;
    }
#endif
    uint8_t status = gap_subevent_le_connection_complete_get_status(packet);
    if (hid_le_cancelling) {
        hid_le_cancel_ended();
        if (status != ERROR_CODE_SUCCESS) {
            return; // the cancel's end; whoever asked was told then. room_tick starts the next
        }
    }
    btstack_run_loop_remove_timer(&hid_le_connect_timer);
    hid_le_connecting = false;
    bool    fresh     = hid_le_fresh;
    hid_le_fresh      = false; // this attempt's connection is over, one way or the other

    if (status != ERROR_CODE_SUCCESS) {
        printf("[le] connection failed (status 0x%02x)\n", status);
        hid_le_start_scan();
        pairing_failed(hid_le_connecting_address, status);
        room_le_connect_result(hid_le_connecting_address, status);
        room_le_idle();
        return;
    }
    bd_addr_t address;
    gap_subevent_le_connection_complete_get_peer_address(packet, address);
    hci_con_handle_t handle = gap_subevent_le_connection_complete_get_connection_handle(packet);
    hid_le_link_t   *link   = hid_le_link_add(
        handle, gap_subevent_le_connection_complete_get_peer_address_type(packet), address);
    room_le_connect_result(hid_le_connecting_address, ERROR_CODE_SUCCESS);
    // Interval in 1.25 ms units (Core 5.3, Vol 4, Part E, 7.7.65.1): how
    // often the device may send, so it bounds the report rate.
    uint16_t interval = gap_subevent_le_connection_complete_get_conn_interval(packet);
    printf("[le] %s: connected, interval %u.%02u ms, latency %u, timeout %u ms\n",
           bd_addr_to_str(address), (unsigned)(interval * 125 / 100),
           (unsigned)(interval * 125 % 100),
           (unsigned)gap_subevent_le_connection_complete_get_conn_latency(packet),
           (unsigned)gap_subevent_le_connection_complete_get_supervision_timeout(packet) * 10);

    if (link != NULL) {
#if HID_LE_SPARES_RADIO
        link->interval = interval;
        link->latency  = gap_subevent_le_connection_complete_get_conn_latency(packet);
        link->timeout  = gap_subevent_le_connection_complete_get_supervision_timeout(packet);
#endif
        pairing_connected(address, handle);
    }
    if (link != NULL && hid_le_connecting_switch2) {
        // No SMP: Switch 2 controllers drop the link if asked to pair.
        link->switch2 = true;
        pairing_secured(address);
        switch2_connected(handle, link->address_type, address);
    } else if (link != NULL) {
        if (fresh &&
            hid_le_is_fresh(gap_subevent_le_connection_complete_get_peer_address_type(packet),
                            address)) {
            // A fresh pairing was asked for: the old bond goes now that this device's link is up,
            // so that it can't be used to encrypt (a device in pairing mode has usually forgotten
            // us). The device may have used a private address: its bond is under its identity.
            bonds_le_forget_device(hid_le_fresh_type, hid_le_fresh_address);
        }
        // Encrypts with stored keys if bonded, otherwise starts pairing.
        sm_request_pairing(handle);
    }
    hid_le_start_scan();
    room_le_idle();
}

// A link this node can't use: its keys are refused, or its HID service can't
// be read. BTstack keeps such a link up, and the device neither works nor
// advertises while it has it, so it's dropped. Then it is left alone for a
// while, so it can go to another node, unless a pairing was under way, which
// has its own answer.
static void hid_le_drop(hid_le_link_t *link, uint8_t status)
{
    hci_con_handle_t        handle = link->handle;
    const hci_connection_t *acl    = hci_connection_for_handle(handle);
    bool                    ours   = pairing_expects(link->address);
    pairing_failed(link->address, status);
    if (acl == NULL || acl->state != OPEN) {
        return; // it has gone, or is going, by itself: not the device's fault
    }
    if (!ours) {
        room_le_unusable(link->address_type, link->address, handle);
    }
    gap_disconnect(handle);
}

static void hid_le_on_connection_update(const uint8_t *packet)
{
    hid_le_link_t *link = hid_le_link_by_handle(
        hci_subevent_le_connection_update_complete_get_connection_handle(packet));
    if (link == NULL) {
        return;
    }
    // Devices often ask for a different interval just after connecting.
    uint16_t interval = hci_subevent_le_connection_update_complete_get_conn_interval(packet);
    printf("[le] %s: interval now %u.%02u ms, latency %u, timeout %u ms (status 0x%02x)\n",
           bd_addr_to_str(link->address), (unsigned)(interval * 125 / 100),
           (unsigned)(interval * 125 % 100),
           (unsigned)hci_subevent_le_connection_update_complete_get_conn_latency(packet),
           (unsigned)hci_subevent_le_connection_update_complete_get_supervision_timeout(packet) * 10,
           hci_subevent_le_connection_update_complete_get_status(packet));
#if HID_LE_SPARES_RADIO
    hid_le_rest_updated(link, hci_subevent_le_connection_update_complete_get_status(packet), interval,
                        hci_subevent_le_connection_update_complete_get_conn_latency(packet),
                        hci_subevent_le_connection_update_complete_get_supervision_timeout(packet));
#endif
}

static void hid_le_on_disconnection(const uint8_t *packet)
{
    hid_le_link_t *link =
        hid_le_link_by_handle(hci_event_disconnection_complete_get_connection_handle(packet));
    if (link == NULL) {
        return;
    }
    printf("[le] %s: disconnected (reason 0x%02x)\n", bd_addr_to_str(link->address),
           hci_event_disconnection_complete_get_reason(packet));
    if (link->switch2) {
        switch2_disconnected(link->handle, hci_event_disconnection_complete_get_reason(packet));
        link->used = false;
        return;
    }
    report_log_forget("le", link->hids_cid);
    tunnel_node_device_down(TUNNEL_TRANSPORT_LE, link->hids_cid,
                            hci_event_disconnection_complete_get_reason(packet));
    link->used        = false;
    link->hid_waiting = false;
    hid_le_hid_started(link->handle);
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

// Sends the next report waiting for a device, if none is on its way. False if
// one can't go: it's dropped then.
static bool hid_le_send_next(hid_le_link_t *link)
{
    bool         good = true;
    out_report_t out;
    while (out_queue_next(link->out, &out)) {
        uint8_t status = hids_host_send_write_report(
            link->hids_cid, out.id, (hid_report_type_t)out.type, out.data, out.length);
        if (status == ERROR_CODE_SUCCESS) {
            out_queue_sending(link->out);
            break;
        }
        out_queue_done(link->out);
        good = false;
    }
    return good;
}

static void hid_le_on_gatt_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                 uint16_t size)
{
    // packet_type is not checked: hids_host sends status events as
    // HCI_EVENT_PACKET but input reports as HCI_EVENT_GATTSERVICE_META
    // (handle_notification_event in BTstack hids_host.c).
    (void)packet_type;
    (void)channel;
    (void)size;
    if (hci_event_packet_get_type(packet) != HCI_EVENT_GATTSERVICE_META) {
        return;
    }

    uint8_t        status;
    uint16_t       cid;
    hid_le_link_t *link;
    switch (hci_event_gattservice_meta_get_subevent_code(packet)) {
    case GATTSERVICE_SUBEVENT_HID_SERVICE_CONNECTED:
        status = gattservice_subevent_hid_service_connected_get_status(packet);
        cid    = gattservice_subevent_hid_service_connected_get_hids_cid(packet);
        printf("[le] id %u: HID service %s (status 0x%02x, %u instance(s))\n", (unsigned)cid,
               status == ERROR_CODE_SUCCESS ? "connected" : "failed", status,
               (unsigned)gattservice_subevent_hid_service_connected_get_num_instances(packet));
        link = hid_le_link_by_hids_cid(cid);
        if (link != NULL) {
            hid_le_hid_started(link->handle);
            if (status != ERROR_CODE_SUCCESS) {
                hid_le_drop(link, status);
            }
        }
#if BLUETEETH_ESP32 || BLUETEETH_PC
        // The ESP32's controller never completes a controller's own request
        // for a 7.5 ms interval (docs/esp32.md): ask for it from this side,
        // or reports come about every 60 ms. The PC node's adapter does the
        // same (docs/pc-adapter-plan.md, tools/adapter-test).
        if (status == ERROR_CODE_SUCCESS && link != NULL) {
            gap_update_connection_parameters(link->handle, 6, 6, 0, 200);
        }
#endif
        if (status == ERROR_CODE_SUCCESS && link != NULL) {
#if HID_LE_SPARES_RADIO
            hid_le_rest_begin(link, hids_host_descriptor_storage_get_descriptor_data(cid, 0),
                              hids_host_descriptor_storage_get_descriptor_len(cid, 0));
#endif
            // Only the first HID service is passed on; devices with more
            // than one are rare and handled later if needed.
            tunnel_node_device_up(TUNNEL_TRANSPORT_LE, cid, link->address_type, link->address,
                                  &link->ids, link->name,
                                  hids_host_descriptor_storage_get_descriptor_data(cid, 0),
                                  hids_host_descriptor_storage_get_descriptor_len(cid, 0));
        }
        break;

    case GATTSERVICE_SUBEVENT_HID_REPORT:
        cid = gattservice_subevent_hid_report_get_hids_cid(packet);
#if HID_LE_SPARES_RADIO
        hid_le_rest_input(cid);
#endif
        report_log_report("le", cid, gattservice_subevent_hid_report_get_report(packet),
                          gattservice_subevent_hid_report_get_report_len(packet));
        if (gattservice_subevent_hid_report_get_service_index(packet) == 0) {
            tunnel_node_device_report(TUNNEL_TRANSPORT_LE, cid,
                                      gattservice_subevent_hid_report_get_report(packet),
                                      gattservice_subevent_hid_report_get_report_len(packet));
        }
        break;

    case GATTSERVICE_SUBEVENT_HID_REPORT_WRITTEN:
        link = hid_le_link_by_hids_cid(gattservice_subevent_hid_report_written_get_hids_cid(packet));
        if (link != NULL) {
            out_queue_done(link->out);
            hid_le_send_next(link);
        }
        break;

    case GATTSERVICE_SUBEVENT_HID_SERVICE_DISCONNECTED:
        printf("[le] id %u: HID service closed\n",
               (unsigned)gattservice_subevent_hid_service_disconnected_get_hids_cid(packet));
        break;

    default:
        break;
    }
}

static void hid_le_connect_hids(hid_le_link_t *link)
{
    uint8_t status = hids_host_connect(link->handle, &hid_le_on_gatt_event,
                                         HID_PROTOCOL_MODE_REPORT, &link->hids_cid);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[le] %s: can't start the HID client (status 0x%02x)\n",
               bd_addr_to_str(link->address), status);
        hid_le_hid_started(link->handle);
        hid_le_drop(link, status);
    }
}

// Device Information Service answers. Its PnP ID gives the vendor and
// product IDs, which tell the service what the device is (a controller
// family, say). Then the HID client starts.
static void hid_le_on_dis_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    if (hci_event_packet_get_type(packet) != HCI_EVENT_GATTSERVICE_META) {
        return;
    }
    hid_le_link_t *link;
    switch (hci_event_gattservice_meta_get_subevent_code(packet)) {
    case GATTSERVICE_SUBEVENT_DEVICE_INFORMATION_PNP_ID:
        link = hid_le_link_by_handle(
            gattservice_subevent_device_information_pnp_id_get_con_handle(packet));
        if (link != NULL && gattservice_subevent_device_information_pnp_id_get_att_status(packet) ==
                                ATT_ERROR_SUCCESS) {
            link->ids.source =
                gattservice_subevent_device_information_pnp_id_get_vendor_source_id(packet);
            link->ids.vendor_id =
                gattservice_subevent_device_information_pnp_id_get_vendor_id(packet);
            link->ids.product_id =
                gattservice_subevent_device_information_pnp_id_get_product_id(packet);
            link->ids.version =
                gattservice_subevent_device_information_pnp_id_get_product_version(packet);
            printf("[le] %s: IDs %04x:%04x v%04x (source %u)\n", bd_addr_to_str(link->address),
                   link->ids.vendor_id, link->ids.product_id, link->ids.version,
                   (unsigned)link->ids.source);
        }
        break;
    case GATTSERVICE_SUBEVENT_DEVICE_INFORMATION_DONE:
        link = hid_le_link_by_handle(
            gattservice_subevent_device_information_done_get_con_handle(packet));
        if (link != NULL && hid_le_hid_starting == link->handle) {
            hid_le_read_name(link);
        }
        break;
    default:
        break;
    }
}

// GAP Device Name answers; then the HID client starts. A plain read returns
// at most MTU - 4 bytes (19 at the default MTU), so a name that fills it is
// read again with a long read.
static void hid_le_on_name_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                 uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    hid_le_link_t *link;
    switch (hci_event_packet_get_type(packet)) {
    case GATT_EVENT_CHARACTERISTIC_VALUE_QUERY_RESULT: {
        link =
            hid_le_link_by_handle(gatt_event_characteristic_value_query_result_get_handle(packet));
        if (link == NULL) {
            break;
        }
        uint16_t length = gatt_event_characteristic_value_query_result_get_value_length(packet);
        if (length > HID_LE_NAME_MAX) {
            length = HID_LE_NAME_MAX;
        }
        memcpy(link->name, gatt_event_characteristic_value_query_result_get_value(packet), length);
        link->name[length] = '\0';
        uint16_t mtu       = 0;
        link->name_handle  = 0;
        if (gatt_client_get_mtu(link->handle, &mtu) == ERROR_CODE_SUCCESS && mtu > 4 &&
            length >= mtu - 4 && length < HID_LE_NAME_MAX) {
            link->name_handle =
                gatt_event_characteristic_value_query_result_get_value_handle(packet);
        }
        break;
    }
    case GATT_EVENT_LONG_CHARACTERISTIC_VALUE_QUERY_RESULT: {
        link = hid_le_link_by_handle(
            gatt_event_long_characteristic_value_query_result_get_handle(packet));
        if (link == NULL) {
            break;
        }
        uint16_t offset =
            gatt_event_long_characteristic_value_query_result_get_value_offset(packet);
        uint16_t length =
            gatt_event_long_characteristic_value_query_result_get_value_length(packet);
        if (offset >= HID_LE_NAME_MAX) {
            break;
        }
        if (length > HID_LE_NAME_MAX - offset) {
            length = HID_LE_NAME_MAX - offset;
        }
        memcpy(link->name + offset,
               gatt_event_long_characteristic_value_query_result_get_value(packet), length);
        link->name[offset + length] = '\0';
        break;
    }
    case GATT_EVENT_QUERY_COMPLETE:
        link = hid_le_link_by_handle(gatt_event_query_complete_get_handle(packet));
        if (link == NULL || hid_le_hid_starting != link->handle) {
            break;
        }
        if (link->name_handle != 0) {
            uint16_t name_handle = link->name_handle;
            link->name_handle    = 0;
            if (gatt_client_read_long_value_of_characteristic_using_value_handle(
                    &hid_le_on_name_event, link->handle, name_handle) == ERROR_CODE_SUCCESS) {
                break; // completes here again
            }
        }
        hid_le_connect_hids(link);
        break;
    default:
        break;
    }
}

static void hid_le_read_name(hid_le_link_t *link)
{
    link->name_handle = 0;
    if (gatt_client_read_value_of_characteristics_by_uuid16(
            &hid_le_on_name_event, link->handle, 0x0001, 0xFFFF,
            ORG_BLUETOOTH_CHARACTERISTIC_GAP_DEVICE_NAME) != ERROR_CODE_SUCCESS) {
        hid_le_connect_hids(link); // no name
    }
}

// Starts reading the device's IDs, name, and then its HID service. One device at a
// time (see hid_le_hid_starting).
static void hid_le_start_hid(hid_le_link_t *link)
{
    if (hid_le_hid_starting != HCI_CON_HANDLE_INVALID && hid_le_hid_starting != link->handle) {
        link->hid_waiting = true; // hid_le_hid_started() starts it
        return;
    }
    link->hid_waiting   = false;
    hid_le_hid_starting = link->handle;
    hid_trace_link(link->handle);
    memset(&link->ids, 0, sizeof link->ids);
    link->name[0] = '\0';
    if (device_information_service_client_query(link->handle, &hid_le_on_dis_event) !=
        ERROR_CODE_SUCCESS) {
        hid_le_read_name(link); // IDs stay unknown
    }
}

// The HID client on `handle` has finished starting (or failed, or the link
// went away): start the next waiting one.
static void hid_le_hid_started(hci_con_handle_t handle)
{
    if (hid_le_hid_starting != handle) {
        return;
    }
    hid_le_hid_starting = HCI_CON_HANDLE_INVALID;
    hid_trace_link(HCI_CON_HANDLE_INVALID);
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        if (hid_le_links[i].used && hid_le_links[i].hid_waiting) {
            hid_le_start_hid(&hid_le_links[i]);
            return;
        }
    }
}

static void hid_le_on_sm_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                               uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET || size < 4) {
        return;
    }
    // Every one of these events starts with its link's handle.
    if (tv_node_has_link(little_endian_read_16(packet, 2))) {
        return;
    }

    hid_le_link_t *link = NULL;
    uint8_t        status;
    bd_addr_t      address;
    switch (hci_event_packet_get_type(packet)) {
    case SM_EVENT_IDENTITY_RESOLVING_SUCCEEDED: {
        sm_event_identity_resolving_succeeded_get_address(packet, address);
        bd_addr_t identity;
        sm_event_identity_resolving_succeeded_get_identity_address(packet, identity);
        uint8_t address_type = sm_event_identity_resolving_succeeded_get_addr_type(packet);
        if (hid_le_is_connected(address) ||
            tv_node_is_box(sm_event_identity_resolving_succeeded_get_identity_addr_type(packet), identity)) {
            break;
        }
        if (room_service_decides()) {
            room_le_resolved(address_type, address,
                             sm_event_identity_resolving_succeeded_get_identity_addr_type(packet),
                             identity);
        } else {
            hid_le_connect_own(address_type, address, identity, false,
                               "bonded device (private address) advertising; connecting to");
        }
        break;
    }

    case SM_EVENT_IDENTITY_RESOLVING_FAILED:
        sm_event_identity_resolving_failed_get_address(packet, address);
        room_le_not_ours(sm_event_identity_resolving_failed_get_addr_type(packet), address);
        if (hid_le_directed_lookup &&
            memcmp(hid_le_directed_address, address, BD_ADDR_LEN) == 0) {
            hid_le_directed_lookup = false;
            hid_le_unknown_directed(sm_event_identity_resolving_failed_get_addr_type(packet),
                                    address);
        }
        break;

    case SM_EVENT_PAIRING_STARTED:
        link = hid_le_link_by_handle(sm_event_pairing_started_get_handle(packet));
        if (link != NULL) {
            link->paired_now = true;
            printf("[le] %s: NEW pairing started\n", bd_addr_to_str(link->address));
        }
        break;

    case SM_EVENT_JUST_WORKS_REQUEST:
        sm_just_works_confirm(sm_event_just_works_request_get_handle(packet));
        break;

    case SM_EVENT_NUMERIC_COMPARISON_REQUEST: {
        // The window confirms the number when it's pairing this device;
        // otherwise it's accepted, as before.
        hci_con_handle_t handle = sm_event_numeric_comparison_request_get_handle(packet);
        sm_event_numeric_comparison_request_get_address(packet, address);
        if (!pairing_prompt(address, handle, TUNNEL_PROMPT_CONFIRM,
                            sm_event_numeric_comparison_request_get_passkey(packet))) {
            sm_numeric_comparison_confirm(handle);
        }
        break;
    }

    case SM_EVENT_PASSKEY_DISPLAY_NUMBER:
        sm_event_passkey_display_number_get_address(packet, address);
        printf("[le] %s has a passkey to type on it\n", bd_addr_to_str(address));
        report_log_private("[le] type %06" PRIu32 " on the keyboard, then press Enter",
                           sm_event_passkey_display_number_get_passkey(packet));
        pairing_prompt(address, sm_event_passkey_display_number_get_handle(packet),
                       TUNNEL_PROMPT_SHOW_PASSKEY,
                       sm_event_passkey_display_number_get_passkey(packet));
        break;

    case SM_EVENT_PASSKEY_INPUT_NUMBER: {
        // Only the window can type the device's passkey in.
        hci_con_handle_t handle = sm_event_passkey_input_number_get_handle(packet);
        sm_event_passkey_input_number_get_address(packet, address);
        if (!pairing_prompt(address, handle, TUNNEL_PROMPT_ENTER_PASSKEY, 0)) {
            printf("[le] %s wants a passkey typed in; pair it from the window\n",
                   bd_addr_to_str(address));
            sm_bonding_decline(handle);
        }
        break;
    }

    case SM_EVENT_IDENTITY_CREATED:
        // Sent as soon as BTstack has stored the bond, perhaps in the place
        // of another device's.
        bonds_le_changed();
        break;

    case SM_EVENT_PAIRING_COMPLETE:
        link   = hid_le_link_by_handle(sm_event_pairing_complete_get_handle(packet));
        status = sm_event_pairing_complete_get_status(packet);
        if (link == NULL) {
            break;
        }
        if (status != ERROR_CODE_SUCCESS) {
            printf("[le] %s: pairing failed (status 0x%02x, reason 0x%02x)\n",
                   bd_addr_to_str(link->address), status,
                   sm_event_pairing_complete_get_reason(packet));
            hid_le_drop(link, status);
            break;
        }
        printf("[le] %s: paired and bonded\n", bd_addr_to_str(link->address));
        pairing_secured(link->address);
        hid_le_start_hid(link);
        break;

    case SM_EVENT_REENCRYPTION_COMPLETE:
        link   = hid_le_link_by_handle(sm_event_reencryption_complete_get_handle(packet));
        status = sm_event_reencryption_complete_get_status(packet);
        if (link == NULL) {
            break;
        }
        // Only these statuses mean the device refused our keys; anything
        // else (e.g. 0x13, 0x3e) means the link went away mid-encryption,
        // which is normal when another node won the connection race.
        if (status == ERROR_CODE_PIN_OR_KEY_MISSING ||
            status == ERROR_CODE_AUTHENTICATION_FAILURE) {
            printf("[le] %s: stored keys REJECTED (status 0x%02x)\n", bd_addr_to_str(link->address),
                   status);
            hid_le_drop(link, status);
            break;
        }
        if (status != ERROR_CODE_SUCCESS) {
            printf("[le] %s: not encrypted (status 0x%02x)\n", bd_addr_to_str(link->address),
                   status);
            hid_le_drop(link, status);
            break;
        }
        printf("[le] %s: encrypted with STORED keys (no pairing)\n", bd_addr_to_str(link->address));
        pairing_secured(link->address);
        hid_le_start_hid(link);
        break;

    default:
        break;
    }
}

static void hid_le_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }

    switch (hci_event_packet_get_type(packet)) {
    case BTSTACK_EVENT_STATE:
        bonds_le_changed();
        hid_le_radio_working = btstack_event_state_get_state(packet) == HCI_STATE_WORKING;
        if (hid_le_radio_working) {
            hid_le_start_scan();
        } else {
            btstack_run_loop_remove_timer(&hid_le_connect_timer);
            hid_le_connecting   = false;
            hid_le_cancelling   = false;
            hid_le_fresh        = false;
            hid_le_hid_starting = HCI_CON_HANDLE_INVALID;
            hid_trace_link(HCI_CON_HANDLE_INVALID);
            // The links are gone with the radio. Their disconnection events
            // come after this one and no longer find a link, so the service
            // is told here; otherwise it lists the devices as connected for
            // good and no node is asked to connect them again.
            for (size_t i = 0; i < sizeof hid_le_links / sizeof hid_le_links[0]; i++) {
                hid_le_link_t *link = &hid_le_links[i];
                if (!link->used) {
                    continue;
                }
                printf("[le] %s: disconnected (the radio went off)\n",
                       bd_addr_to_str(link->address));
                if (link->switch2) {
                    switch2_disconnected(link->handle,
                                         ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
                } else {
                    report_log_forget("le", link->hids_cid);
                    tunnel_node_device_down(TUNNEL_TRANSPORT_LE, link->hids_cid,
                                            ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
                }
            }
            memset(hid_le_links, 0, sizeof hid_le_links);
        }
        break;

    case GAP_EVENT_ADVERTISING_REPORT:
        hid_le_on_advertisement(packet);
        break;

    case HCI_EVENT_META_GAP:
        if (hci_event_gap_meta_get_subevent_code(packet) == GAP_SUBEVENT_LE_CONNECTION_COMPLETE) {
            hid_le_on_connection_complete(packet);
        }
        break;

    case HCI_EVENT_DISCONNECTION_COMPLETE:
        hid_le_on_disconnection(packet);
        break;

    case HCI_EVENT_LE_META:
        if (hci_event_le_meta_get_subevent_code(packet) ==
            HCI_SUBEVENT_LE_CONNECTION_UPDATE_COMPLETE) {
            hid_le_on_connection_update(packet);
        }
        break;

    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

void hid_le_init(void)
{
#if BLUETEETH_ESP32
    hid_le_queues = calloc(HID_LE_MAX_LINKS, sizeof *hid_le_queues);
    if (hid_le_queues == NULL) {
        abort(); // nothing else runs yet: it can't be short of memory
    }
#endif
    // Since 1.8.3 BTstack's defaults are Secure Connections only, with 16-byte
    // keys. Many mice, keyboards and controllers pair the older way, and those
    // paired already did: they must keep working. Secure Connections is still
    // used with every device that has it (sm_set_authentication_requirements).
    sm_set_secure_connections_only_mode(false);
    sm_set_encryption_key_size_range(7, 16);
#if BLUETEETH_ESP32
    // BTstack's defaults, but a 2 s supervision timeout instead of 720 ms:
    // the ESP32 shares its radio with Wi-Fi and can go quiet for longer.
    gap_set_connection_parameters(0x0060, 0x0030, 0x0008, 0x0018, 4, 200, 0, 0);
#endif
    hids_host_init(hid_le_descriptors, sizeof hid_le_descriptors);
    device_information_service_client_init();
    hid_trace_init();

    hid_le_hci_registration.callback = &hid_le_on_hci_event;
    hci_add_event_handler(&hid_le_hci_registration);
    hid_le_sm_registration.callback = &hid_le_on_sm_event;
    sm_add_event_handler(&hid_le_sm_registration);
}

uint8_t hid_le_pair(uint8_t address_type, const uint8_t address[6])
{
    if (!hid_le_radio_working) {
        printf("[le] radio is off\n");
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    if (switch2_claim(address)) {
        return hid_le_connect(address_type, address, true, "connecting (Switch 2, no pairing) to");
    }
    // Already connected: refused without touching the bond, which a refused `pair` must never cost.
    if (hid_le_is_connected(address)) {
        printf("[le] %s is connected already; not paired again (disconnect it first)\n", bd_addr_to_str(address));
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    // `pair` means a fresh pairing, as for Classic: a device in pairing mode
    // has usually forgotten us, so old keys would only be refused. The old
    // bond is forgotten when the link is up (hid_le_on_connection_complete),
    // not before: a connect that fails leaves it as it was.
    uint8_t status = hid_le_connect(address_type, address, false, "pairing with");
    if (status == ERROR_CODE_SUCCESS) {
        hid_le_fresh      = true;
        hid_le_fresh_type = address_type;
        memcpy(hid_le_fresh_address, address, BD_ADDR_LEN);
    }
    return status;
}

uint8_t hid_le_connect_device(uint8_t address_type, const uint8_t address[6], bool switch2)
{
    if (!hid_le_radio_working) {
        return ERROR_CODE_CONTROLLER_BUSY; // not "busy": the caller gives up
    }
    return hid_le_connect(address_type, address, switch2,
                          switch2 ? "the service chose us; connecting (Switch 2) to"
                                  : "the service chose us; connecting to");
}

void hid_le_scan_at(hid_le_scan_t level)
{
    if (level != hid_le_scan_level) {
        hid_le_scan_level = level;
        hid_le_set_scan(); // BTstack applies it to a scan that is running
    }
}

void hid_le_search_changed(void)
{
#if HID_LE_SPARES_RADIO
    hid_le_set_scan();
#endif
}

bool hid_le_busy(void)
{
    return hid_le_connecting || hid_le_cancelling;
}

bool hid_le_has_link(const uint8_t address[6])
{
    return hid_le_is_connected(address) ||
           (hid_le_connecting && memcmp(hid_le_connecting_address, address, BD_ADDR_LEN) == 0);
}

void hid_le_cancel_connect(const uint8_t address[6])
{
    if (hid_le_connecting && memcmp(hid_le_connecting_address, address, BD_ADDR_LEN) == 0) {
        hid_le_cancel();
    }
}

#if BLUETEETH_PC
int hid_le_pc_wanted(uint8_t address_types[], uint8_t addresses[][6], int max)
{
    if (!hid_le_radio_working || hid_le_connecting || hid_le_cancelling ||
        !node_settings_device_allowed()) {
        return 0;
    }
    int count = 0;
    for (int i = 0; i < le_device_db_max_count() && count < max; i++) {
        int       type = BD_ADDR_TYPE_UNKNOWN;
        bd_addr_t address;
        sm_key_t  irk;
        le_device_db_info(i, &type, address, irk);
        memset(irk, 0, sizeof irk);
        bool fixed = type == BD_ADDR_TYPE_LE_PUBLIC ||
                     (type == BD_ADDR_TYPE_LE_RANDOM && (address[0] & HID_LE_ADDRESS_SUBTYPE_MASK) == HID_LE_STATIC_RANDOM);
        // Devices with a private address stay on the scan path: a white list can't hold an address that changes.
        if (!fixed || hid_le_is_connected(address) || tv_node_is_box((uint8_t)type, address) || room_refusing(TUNNEL_TRANSPORT_LE, address)) {
            continue;
        }
        address_types[count] = (uint8_t)type;
        memcpy(addresses[count], address, BD_ADDR_LEN);
        count++;
    }
    return count;
}
#endif

int hid_le_link_count(void)
{
    return hid_le_connected_count() + (hid_le_connecting ? 1 : 0);
}

bool hid_le_send_report(uint16_t hids_cid, uint8_t report_type, int report_id,
                        const uint8_t *report, uint8_t length)
{
    hid_le_link_t *link = hid_le_link_by_hids_cid(hids_cid);
    if (link == NULL) {
        return false;
    }
    // Devices without report IDs have ID 0 in their Report Reference.
    const out_report_t out = {
        .type   = report_type,
        .id     = report_id < 0 ? 0 : (uint8_t)report_id,
        .length = length,
        .data   = report,
    };
    return out_queue_put(link->out, &out, report_type == HID_REPORT_TYPE_OUTPUT) &&
           hid_le_send_next(link);
}

int hid_le_connected_count(void)
{
    int count = 0;
    for (int i = 0; i < HID_LE_MAX_LINKS; i++) {
        count += hid_le_links[i].used ? 1 : 0;
    }
    return count;
}

// =============================================================================
// GET_REPORT
// =============================================================================

static void hid_le_get_finish(hid_le_link_t *link, uint8_t status)
{
    link->get_step = HID_LE_GET_IDLE;
    tunnel_node_device_got_report(TUNNEL_TRANSPORT_LE, link->hids_cid, status, link->get_buffer,
                                  link->get_length);
}

static void hid_le_on_get_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                uint16_t size);

// Starts reading the wanted report. Returns TUNNEL_REPLY_OK if started; any
// other code is the answer, and the caller passes it on.
static uint8_t hid_le_get_read(hid_le_link_t *link)
{
    const hid_le_report_t *found = NULL;
    for (int i = 0; i < link->report_count; i++) {
        const hid_le_report_t *report = &link->reports[i];
        if (report->report_type == link->get_type && report->report_id == link->get_id) {
            found = report;
            break;
        }
    }
    if (found == NULL) {
        link->get_step = HID_LE_GET_IDLE;
        return TUNNEL_REPLY_NO_SUCH;
    }
    link->get_step   = HID_LE_GET_READING;
    link->get_length = 0;
    // A long read: a plain read stops at MTU - 1 bytes.
    uint8_t status = gatt_client_read_long_value_of_characteristic_using_value_handle(
        &hid_le_on_get_event, link->handle, found->value_handle);
    if (status != ERROR_CODE_SUCCESS) {
        link->get_step = HID_LE_GET_IDLE;
        return TUNNEL_REPLY_BUSY; // the GATT client is busy with this device
    }
    return TUNNEL_REPLY_OK;
}

static void hid_le_get_find_references(hid_le_link_t *link)
{
    link->get_step = HID_LE_GET_FINDING_REFERENCES;
    // Read By Type works on descriptors too: one request reads every Report
    // Reference, each with its handle.
    uint8_t status = gatt_client_read_value_of_characteristics_by_uuid16(
        &hid_le_on_get_event, link->handle, 0x0001, 0xFFFF,
        ORG_BLUETOOTH_DESCRIPTOR_REPORT_REFERENCE);
    if (status != ERROR_CODE_SUCCESS) {
        hid_le_get_finish(link, TUNNEL_REPLY_BUSY);
    }
}

// A Report Reference belongs to the Report characteristic whose handle range
// holds it.
static void hid_le_get_on_reference(hid_le_link_t *link, uint16_t handle, const uint8_t *value,
                                    uint16_t length)
{
    if (length < 2) {
        return;
    }
    for (int i = 0; i < link->report_count; i++) {
        hid_le_report_t *report = &link->reports[i];
        if (handle > report->value_handle && handle <= report->end_handle) {
            report->report_id   = value[0];
            report->report_type = value[1];
            return;
        }
    }
}

static void hid_le_on_get_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    hid_le_link_t *link;
    switch (hci_event_packet_get_type(packet)) {
    case GATT_EVENT_CHARACTERISTIC_QUERY_RESULT: {
        link = hid_le_link_by_handle(gatt_event_characteristic_query_result_get_handle(packet));
        if (link == NULL || link->get_step != HID_LE_GET_FINDING_REPORTS ||
            link->report_count >= HID_LE_MAX_REPORTS) {
            break;
        }
        gatt_client_characteristic_t characteristic;
        gatt_event_characteristic_query_result_get_characteristic(packet, &characteristic);
        link->reports[link->report_count++] = (hid_le_report_t){
            .value_handle = characteristic.value_handle,
            .end_handle   = characteristic.end_handle,
        };
        break;
    }
    case GATT_EVENT_CHARACTERISTIC_VALUE_QUERY_RESULT:
        link =
            hid_le_link_by_handle(gatt_event_characteristic_value_query_result_get_handle(packet));
        if (link == NULL || link->get_step != HID_LE_GET_FINDING_REFERENCES) {
            break;
        }
        hid_le_get_on_reference(
            link, gatt_event_characteristic_value_query_result_get_value_handle(packet),
            gatt_event_characteristic_value_query_result_get_value(packet),
            gatt_event_characteristic_value_query_result_get_value_length(packet));
        break;
    case GATT_EVENT_LONG_CHARACTERISTIC_VALUE_QUERY_RESULT: {
        link = hid_le_link_by_handle(
            gatt_event_long_characteristic_value_query_result_get_handle(packet));
        if (link == NULL || link->get_step != HID_LE_GET_READING) {
            break;
        }
        uint16_t offset =
            gatt_event_long_characteristic_value_query_result_get_value_offset(packet);
        uint16_t length =
            gatt_event_long_characteristic_value_query_result_get_value_length(packet);
        if (offset >= HID_LE_MAX_GET) {
            break;
        }
        if (length > HID_LE_MAX_GET - offset) {
            length = HID_LE_MAX_GET - offset;
        }
        memcpy(link->get_buffer + offset,
               gatt_event_long_characteristic_value_query_result_get_value(packet), length);
        if (offset + length > link->get_length) {
            link->get_length = offset + length;
        }
        break;
    }
    case GATT_EVENT_QUERY_COMPLETE: {
        link = hid_le_link_by_handle(gatt_event_query_complete_get_handle(packet));
        if (link == NULL) {
            break;
        }
        uint8_t att_status = gatt_event_query_complete_get_att_status(packet);
        switch (link->get_step) {
        case HID_LE_GET_FINDING_REPORTS:
            if (att_status != ATT_ERROR_SUCCESS || link->report_count == 0) {
                hid_le_get_finish(link, TUNNEL_REPLY_NO_SUCH);
            } else {
                hid_le_get_find_references(link);
            }
            break;
        case HID_LE_GET_FINDING_REFERENCES: {
            // "Attribute not found" ends every Read By Type; keep what was read.
            link->reports_known = true;
            uint8_t status      = hid_le_get_read(link);
            if (status != TUNNEL_REPLY_OK) {
                hid_le_get_finish(link, status);
            }
            break;
        }
        case HID_LE_GET_READING:
            hid_le_get_finish(link, att_status == ATT_ERROR_SUCCESS ? TUNNEL_REPLY_OK
                                                                    : TUNNEL_REPLY_REFUSED);
            break;
        default:
            break;
        }
        break;
    }
    default:
        break;
    }
}

uint8_t hid_le_get_report(uint16_t hids_cid, uint8_t report_type, uint8_t report_id)
{
    hid_le_link_t *link = hid_le_link_by_hids_cid(hids_cid);
    if (link == NULL) {
        return TUNNEL_REPLY_SEND_FAILED;
    }
    if (link->get_step != HID_LE_GET_IDLE) {
        return TUNNEL_REPLY_BUSY;
    }
    link->get_type   = report_type;
    link->get_id     = report_id;
    link->get_length = 0;
    if (link->reports_known) {
        return hid_le_get_read(link);
    }
    link->get_step     = HID_LE_GET_FINDING_REPORTS;
    link->report_count = 0;
    uint8_t status     = gatt_client_discover_characteristics_for_handle_range_by_uuid16(
        &hid_le_on_get_event, link->handle, 0x0001, 0xFFFF, ORG_BLUETOOTH_CHARACTERISTIC_REPORT);
    if (status != ERROR_CODE_SUCCESS) {
        link->get_step = HID_LE_GET_IDLE;
        return TUNNEL_REPLY_BUSY; // the GATT client is busy with this device
    }
    return TUNNEL_REPLY_OK;
}
