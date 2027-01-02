/*
 * The node's end of the tunnel protocol. See tunnel_node.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "tunnel_node.h"

#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "link_room.h"
#if BLUETEETH_CONSOLE_USB
#include "console_node.h"
#endif
#if BLUETEETH_AUDIO
#include "audio.h"
#include "audio_watch.h"
#endif
#if BLUETEETH_MIC
#include "audio_mic.h"
#endif
#include "btstack.h"
#include "hid_classic.h"
#include "hardware/watchdog.h"
#include "hid_kind.h"
#include "discovery.h"
#include "hid_le.h"
#include "identity.h"
#if BLUETEETH_LIGHT_HW
#include "light.h"
#endif
#include "name_cut.h"
#include "node_settings.h"
#include "pad_node.h"
#include "pairing.h"
#include "pico/time.h"
#include "pico/unique_id.h"
#include "radio.h"
#include "radio_watch.h"
#include "bt_capture.h"
#include "room.h"
#include "switch2_wake.h"
#include "tv_node.h"
#include "switch2.h"
#include "usb_link.h"
#if BLUETEETH_WIFI
#include "net_kx.h"
#include "net_link.h"
#include "node_page.h"
#include "setup_password.h"
#include "wifi.h"
#include "wifi_change.h"
#endif
#if BLUETEETH_OTA
#include "ota.h"
#include "resets.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    TUNNEL_NODE_MAX_DEVICES = NODE_SETTINGS_MAX_DEVICES,
    TUNNEL_NODE_MAX_OUTPUT  = 255, // BTstack's report length is a uint8_t
    TUNNEL_NODE_NO_ID       = -1,
    // A GET_REPORT the device hasn't answered by then is answered "timed out"
    // (protocol/tunnel.md §4.2: "at most about 1 s later").
    TUNNEL_NODE_GET_TIMEOUT_MS = 1000,
    TUNNEL_NODE_REPLY_FIXED    = 5,
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool              used;
    uint8_t           transport;
    uint16_t          id;
    uint8_t           address_type;
    uint8_t           address[TUNNEL_ADDRESS_LEN];
    bool              uses_report_ids;
    // How many devices have had this index (§22), and whether its
    // DEV_CONNECTED said so: only then can its reports go in batches.
    uint8_t           generation;
    bool              batched;
    tunnel_node_ids_t ids;
    uint8_t           name_length;
    char              name[TUNNEL_MAX_NAME];
    hid_kind_t        kind;        // from its descriptor and IDs, for moving by kind
    hci_con_handle_t  rssi_handle; // the ACL link signal is read on
    int8_t            rssi;        // its last reading (dBm), 0 none yet
    // BTstack sends output reports later, from this buffer, so it must
    // outlive the frame. A second report before the first has gone out
    // replaces its bytes: for LEDs and rumble the newest is what matters.
    // Over Bluetooth LE they wait their turn instead (out_queue.h).
    uint8_t output[TUNNEL_NODE_MAX_OUTPUT];
    // The GET_REPORT being answered, if any: one at a time per device.
    bool                   get_pending;
    uint8_t                get_type;
    uint8_t                get_id;
    uint16_t               get_request;
    btstack_timer_source_t get_timer;
} tunnel_node_device_t;

static tunnel_node_device_t tunnel_node_devices[TUNNEL_NODE_MAX_DEVICES];
static uint8_t              tunnel_node_frame[TUNNEL_MAX_FRAME];
static uint8_t              tunnel_node_payload[TUNNEL_MAX_PAYLOAD];
static uint8_t              tunnel_node_reply[TUNNEL_MAX_PAYLOAD - TUNNEL_NODE_REPLY_FIXED];
static uint16_t             tunnel_node_seq;
static uint32_t             tunnel_node_frames_sent;
static uint32_t             tunnel_node_frames_dropped;
static uint32_t             tunnel_node_frames_received;
static uint32_t             tunnel_node_errors_sent;

// =============================================================================
// Helpers: sending
// =============================================================================

// Every frame takes a seq even if it's dropped, so the service sees the gap.
// Before the service's first frame the node is silent (protocol/tunnel.md §3): nothing is made, so no seq is taken.
static void tunnel_node_send(uint8_t type, size_t length, uint32_t timestamp)
{
    if (tunnel_node_frames_received == 0) {
        return;
    }
    tunnel_frame_t frame = {
        .type      = type,
        .seq       = tunnel_node_seq++,
        .timestamp = timestamp,
        .length    = (uint16_t)length,
        .payload   = tunnel_node_payload,
    };
    size_t size = tunnel_frame_encode(&frame, tunnel_node_frame, sizeof tunnel_node_frame);
#if BLUETEETH_WIFI
    // Not by Wi-Fi once the service speaks over USB: Wi-Fi is closed for that within a second, and the
    // answers to the first USB frames would leave on the wrong link meanwhile (link_room.h).
    bool usb  = link_room_over_usb(net_link_ready(), usb_link_service_present());
    bool sent = size > 0 && (usb ? usb_link_send(tunnel_node_frame, size)
                                 : net_link_send(tunnel_node_frame, size));
#else
    bool sent = size > 0 && usb_link_send(tunnel_node_frame, size);
#endif
    if (sent) {
        tunnel_node_frames_sent++;
    } else {
        tunnel_node_frames_dropped++;
    }
}

static void tunnel_node_identity_soon(void);

uint8_t *tunnel_node_batch_buffer(void)
{
    return tunnel_node_payload;
}

void tunnel_node_send_message(uint8_t type, const uint8_t *payload, size_t length)
{
    if (length > sizeof tunnel_node_payload) {
        return;
    }
    if (payload != tunnel_node_payload && length > 0) {
        memcpy(tunnel_node_payload, payload, length);
    }
    tunnel_node_send(type, length, time_us_32());
    if (type == TUNNEL_TYPE_BOND_RECORD) {
        // Link keys: don't leave them lying in RAM (standards §1.2).
        memset(tunnel_node_payload, 0, length);
        memset(tunnel_node_frame, 0, sizeof tunnel_node_frame);
    }
    // A bond stored, forgotten or made: IDENTITY's bond count may change.
    if (type == TUNNEL_TYPE_BOND_PUSHED || type == TUNNEL_TYPE_BOND_DELETED ||
        type == TUNNEL_TYPE_BOND_RECORD) {
        tunnel_node_identity_soon();
    }
}

static void tunnel_node_send_log(uint8_t level, const char *text)
{
    tunnel_log_t log    = {.level = level, .length = (uint16_t)strlen(text), .text = text};
    size_t       length = tunnel_log_encode(&log, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_LOG, length, time_us_32());
}

void tunnel_node_log(uint8_t level, const char *text)
{
    tunnel_node_send_log(level, text);
}

#if BLUETEETH_PC
void tunnel_node_log_info(const char *text)
{
    tunnel_node_send_log(TUNNEL_LOG_INFO, text);
}
#endif

bool tunnel_node_link(uint8_t dev, tunnel_node_link_t *link)
{
    if (dev >= TUNNEL_NODE_MAX_DEVICES || !tunnel_node_devices[dev].used) {
        return false;
    }
    const tunnel_node_device_t *device  = &tunnel_node_devices[dev];
    bool                        classic = device->transport == TUNNEL_TRANSPORT_CLASSIC;
    hci_connection_t           *found   = hci_connection_for_bd_addr_and_type(
        device->address, classic ? BD_ADDR_TYPE_ACL : (bd_addr_type_t)device->address_type);
    if (found == NULL) {
        return false;
    }
    link->classic  = classic;
    link->handle   = found->con_handle;
    link->interval = classic ? 0 : found->le_connection_interval;
    return true;
}

static void tunnel_node_send_error(uint8_t code, const tunnel_frame_t *cause)
{
    tunnel_error_t error = {.code = code, .frame_type = cause->type, .frame_seq = cause->seq};
    size_t length = tunnel_error_encode(&error, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_errors_sent++;
    tunnel_node_send(TUNNEL_TYPE_ERROR, length, time_us_32());
}

static void tunnel_node_send_hello(void)
{
    tunnel_hello_t hello = {
        .protocol_version = TUNNEL_PROTOCOL_VERSION,
        .firmware_major   = BLUETEETH_VERSION_MAJOR,
        .firmware_minor   = BLUETEETH_VERSION_MINOR,
        .firmware_patch   = BLUETEETH_VERSION_PATCH,
        .max_devices      = TUNNEL_NODE_MAX_DEVICES,
        .max_payload      = TUNNEL_MAX_PAYLOAD,
    };
    size_t length = tunnel_hello_encode(&hello, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_HELLO, length, time_us_32());
}

// Which board this is and what it can do (protocol/tunnel.md §4.1), after
// HELLO: the window shows the board and greys out updates it can't take.
static void tunnel_node_send_board(void)
{
    uint8_t features = 0;
#if BLUETEETH_OTA
    if (OTA_SUPPORTED) {
        features |= TUNNEL_BOARD_UPDATES;
    }
#endif
#if BLUETEETH_CONSOLE_USB
    features |= TUNNEL_BOARD_CONSOLE | TUNNEL_BOARD_PAD;
#endif
#if BLUETEETH_AUDIO
    if (!pad_node_on()) {
        features |= TUNNEL_BOARD_AUDIO;
#if BLUETEETH_MIC
        features |= TUNNEL_BOARD_MIC;
#endif
    }
#endif
#if BLUETEETH_TV
    if (!pad_node_on()) {
        features |= TUNNEL_BOARD_TV;
    }
#endif
    // The serial number too: a node on a USB-serial chip (ESP32) can't give
    // it in its USB descriptor, so the service learns it here.
    char serial[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(serial, sizeof serial);
    size_t length = tunnel_node_board_encode(features, BLUETEETH_BOARD_NAME, serial,
                                             tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_NODE_BOARD, length, time_us_32());
}

// The device's report descriptor, looked up afresh each time: BTstack keeps
// all descriptors in one buffer and moves them up when a device goes away,
// so a pointer kept from connection time can go stale.
static const uint8_t *tunnel_node_descriptor(const tunnel_node_device_t *device, uint16_t *length)
{
#if BLUETEETH_AUDIO
    if (device->id == AUDIO_DEVICE_ID && device->transport == TUNNEL_TRANSPORT_CLASSIC) {
        return audio_descriptor(length);
    }
#endif
    if (device->transport == TUNNEL_TRANSPORT_CLASSIC) {
        *length = hid_descriptor_storage_get_descriptor_len(device->id);
        return hid_descriptor_storage_get_descriptor_data(device->id);
    }
    if (switch2_is_id(device->id)) {
        return switch2_descriptor(length);
    }
    *length = hids_host_descriptor_storage_get_descriptor_len(device->id, 0);
    return hids_host_descriptor_storage_get_descriptor_data(device->id, 0);
}

// How many bytes of `name` fit in a DEV_CONNECTED name: at most
// TUNNEL_MAX_NAME, never ending inside a UTF-8 character.
static uint8_t tunnel_node_name_length(const char *name)
{
    if (name == NULL) {
        return 0;
    }
    return (uint8_t)name_cut(name, strnlen(name, TUNNEL_MAX_NAME + 1), TUNNEL_MAX_NAME);
}

#if BLUETEETH_AUDIO
// The sound this device takes, after its DEV_CONNECTED (§25).
static void tunnel_node_send_audio_format(uint8_t dev)
{
    tunnel_audio_format_t format;
    if (tunnel_node_devices[dev].kind != HID_KIND_AUDIO || !audio_format(&format)) {
        return;
    }
    format.dev = dev;
    size_t length =
        tunnel_audio_format_encode(&format, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_AUDIO_FORMAT, length, time_us_32());
}
#endif

static void tunnel_node_send_connected(uint8_t dev)
{
    tunnel_node_device_t *device = &tunnel_node_devices[dev];
    uint16_t                    descriptor_length;
    const uint8_t              *descriptor = tunnel_node_descriptor(device, &descriptor_length);
    if (descriptor == NULL || descriptor_length == 0) {
        tunnel_node_send_log(TUNNEL_LOG_ERROR, "device's report descriptor is gone");
        return;
    }
    tunnel_dev_connected_t message = {
        .dev               = dev,
        .transport         = device->transport,
        .address_type      = device->address_type,
        .id_source         = device->ids.source,
        .vendor_id         = device->ids.vendor_id,
        .product_id        = device->ids.product_id,
        .version           = device->ids.version,
        .name_length       = device->name_length,
        .name              = device->name,
        .descriptor_length = descriptor_length,
        .descriptor        = descriptor,
    };
    memcpy(message.address, device->address, TUNNEL_ADDRESS_LEN);
    size_t length =
        tunnel_dev_connected_encode(&message, tunnel_node_payload, sizeof tunnel_node_payload);
    if (length == 0) {
        // Too big for one frame (§4.2): say so instead of announcing it.
        tunnel_node_send_log(TUNNEL_LOG_ERROR, "device's report descriptor is too long to send");
        return;
    }
    device->batched = length < sizeof tunnel_node_payload;
    if (device->batched) {
        tunnel_node_payload[length++] = device->generation;
    }
    tunnel_node_send(TUNNEL_TYPE_DEV_CONNECTED, length, time_us_32());
#if BLUETEETH_AUDIO
    tunnel_node_send_audio_format(dev);
#endif
}

#if BLUETEETH_WIFI
// Whether a later report like this one makes it worthless: a controller's
// buttons and sticks. Not a Switch controller's answer to a command (0x21;
// 0x06 on a Switch 2 one), nor anything of a Steam controller's, which sends
// different things under one ID.
static bool tunnel_node_is_state(const tunnel_node_device_t *device, uint8_t report_id)
{
    enum { NINTENDO = 0x057E, VALVE = 0x28DE, SWITCH_ANSWER = 0x21, SWITCH2_ANSWER = 0x06 };
    bool answer = device->ids.vendor_id == NINTENDO &&
                  (report_id == SWITCH_ANSWER || report_id == SWITCH2_ANSWER);
    return device->kind == HID_KIND_CONTROLLER && device->uses_report_ids &&
           device->ids.vendor_id != VALVE && !answer;
}

// Input flowing: at least this many reports in a second, and until this many
// seconds without. A controller at rest sends one or two.
enum { TUNNEL_NODE_FLOW_REPORTS = 10, TUNNEL_NODE_FLOW_S = 5 };
static uint32_t tunnel_node_flow_reports; // since the last look
static uint8_t  tunnel_node_flow_left;    // seconds it still counts as flowing

// Less Bluetooth scanning while a device here is used over Wi-Fi, or this
// node's console is played on through another node: the two share an antenna.
// Least while input flows either way, but not while a device is
// looked for or paired, which needs the scan.
static void tunnel_node_share_antenna(void)
{
    bool any = false;
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        any = any || tunnel_node_devices[i].used;
    }
#if BLUETEETH_CONSOLE_USB
    bool console = console_node_played();
#else
    bool console = false;
#endif
    bool playing = (any || console) && net_link_ready();
    bool looking = discovery_active() || pairing_busy() || pairing_button_busy();
#if BLUETEETH_AUDIO
    bool sound = audio_playing();
#else
    bool sound = false;
#endif
    bool rare    = (tunnel_node_flow_left > 0 || console || sound) && !looking;
    if (pad_node_on()) {
        return; // it looks for nobody
    }
    hid_le_scan_at(!playing ? HID_LE_SCAN_FULL : rare ? HID_LE_SCAN_RARE : HID_LE_SCAN_LIGHT);
#if BLUETEETH_ESP32
    // Off, it lets a Bluetooth LE controller's reports through sooner. A Classic
    // one's link takes all the time it is given, and Wi-Fi then got none: a
    // DualSense's node lost its server every few seconds.
    wifi_timed_sharing(!playing || hid_classic_connected_count() > 0);
#endif
}
#endif

// =============================================================================
// Helpers: device table
// =============================================================================

static int tunnel_node_find(uint8_t transport, uint16_t id)
{
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        const tunnel_node_device_t *device = &tunnel_node_devices[i];
        if (device->used && device->transport == transport && device->id == id) {
            return i;
        }
    }
    return -1;
}

static int tunnel_node_free_slot(void)
{
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        if (!tunnel_node_devices[i].used) {
            return i;
        }
    }
    return -1;
}

// =============================================================================
// Helpers: frames from the service
// =============================================================================

#if BLUETEETH_WIFI
static void tunnel_node_send_wifi_status(void)
{
    wifi_state_t state;
    wifi_get_state(&state);
    size_t ssid_length       = strlen(state.ssid);
    uint8_t *p               = tunnel_node_payload;
    p[0]                     = state.configured ? 1 : 0;
    p[1]                     = (uint8_t)state.link_status;
    p[2]                     = (uint8_t)state.rssi;
    memcpy(&p[3], state.ip, 4);
    p[7]                     = net_link_state();
    p[8]                     = (uint8_t)ssid_length;
    memcpy(&p[9], state.ssid, ssid_length);
    p[9 + ssid_length] = state.channel;
    tunnel_node_send(TUNNEL_TYPE_WIFI_STATUS, 10 + ssid_length, time_us_32());
}

// SETUP_NETWORK: name_len, name, pass_len, password (0: it couldn't be stored).
static void tunnel_node_send_setup_network(void)
{
    char name[NODE_PAGE_SETUP_NAME];
    char password[SETUP_PASSWORD_LENGTH + 1];
    node_page_setup_name(name);
    size_t name_length     = strlen(name);
    size_t password_length = setup_password_get(password) ? strlen(password) : 0;

    uint8_t *p = tunnel_node_payload;
    p[0]       = (uint8_t)name_length;
    memcpy(&p[1], name, name_length);
    p[1 + name_length] = (uint8_t)password_length;
    memcpy(&p[2 + name_length], password, password_length);
    size_t length = 2 + name_length + password_length;
    tunnel_node_send(TUNNEL_TYPE_SETUP_NETWORK, length, time_us_32());
    memset(p, 0, length);
    memset(password, 0, sizeof password);
}

// WIFI_SETUP: ssid_len, ssid, pass_len, password; ssid_len 0 forgets.
static bool tunnel_node_on_wifi_setup(const tunnel_frame_t *frame)
{
    const uint8_t *p = frame->payload;
    size_t         n = frame->length;
    // The ssid's length first: the password's length byte is read only once
    // it's known to be there.
    if (n < 2 || p[0] > 32 || n < (size_t)2 + p[0] || p[1 + p[0]] > 63 ||
        n != (size_t)2 + p[0] + p[1 + p[0]]) {
        return false;
    }
    if (p[0] == 0) {
        wifi_forget();
        return true;
    }
    char ssid[33];
    char password[64];
    memcpy(ssid, &p[1], p[0]);
    ssid[p[0]] = '\0';
    memcpy(password, &p[2 + p[0]], p[1 + p[0]]);
    password[p[1 + p[0]]] = '\0';
    bool ok = memchr(ssid, '\0', p[0]) == NULL && wifi_set(ssid, password);
    memset(password, 0, sizeof password);
    return ok;
}

void tunnel_node_send_wifi_change(void)
{
    if (wifi_change_report(tunnel_node_payload)) {
        tunnel_node_send(TUNNEL_TYPE_WIFI_CHANGE_STATE, WIFI_CHANGE_REPORT, time_us_32());
    }
}

static void tunnel_node_on_wifi_change(const tunnel_frame_t *frame)
{
    bool busy = node_page_setup_active();
#if BLUETEETH_OTA
    busy = busy || ota_busy();
#endif
    wifi_change_request(frame->payload, frame->length, busy, btstack_run_loop_get_time_ms());
    tunnel_node_send_wifi_change();
}

void tunnel_node_wifi_changed(void)
{
    tunnel_node_send_wifi_status();
    tunnel_node_share_antenna();
}

// status u8 (0 ok, 1 couldn't scan), count u8, then per network: rssi i8,
// secured u8, channel u8, ssid_len u8, ssid.
void tunnel_node_wifi_scan_done(bool ok)
{
    const wifi_network_seen_t *seen  = NULL;
    int                        count = ok ? wifi_scan_results(&seen) : 0;
    uint8_t                   *p     = tunnel_node_payload;
    size_t                     n     = 2;
    p[0]                             = ok ? 0 : 1;
    p[1]                             = 0;
    for (int i = 0; i < count; i++) {
        size_t ssid_length = strlen(seen[i].ssid);
        if (n + 4 + ssid_length > sizeof tunnel_node_payload) {
            break;
        }
        p[n++] = (uint8_t)seen[i].rssi;
        p[n++] = seen[i].secured ? 1 : 0;
        p[n++] = seen[i].channel;
        p[n++] = (uint8_t)ssid_length;
        memcpy(&p[n], seen[i].ssid, ssid_length);
        n += ssid_length;
        p[1]++;
    }
    tunnel_node_send(TUNNEL_TYPE_WIFI_SCAN_RESULT, n, time_us_32());
}
#endif

#if BLUETEETH_OTA
static btstack_timer_source_t tunnel_node_ota_timer;

static void tunnel_node_ota_restart(btstack_timer_source_t *timer)
{
    (void)timer;
    ota_restart();
}
#endif

// =============================================================================
// Signal strength: LINK_QUALITY once a second per connected device
// =============================================================================

enum { TUNNEL_NODE_RSSI_MS = 1000 };
static btstack_timer_source_t                tunnel_node_rssi_timer;
static btstack_packet_callback_registration_t tunnel_node_rssi_events;
static bool                                  tunnel_node_rssi_started;

static void tunnel_node_rssi_tick(btstack_timer_source_t *timer)
{
#if BLUETEETH_WIFI
    if (tunnel_node_flow_reports >= TUNNEL_NODE_FLOW_REPORTS) {
        tunnel_node_flow_left = TUNNEL_NODE_FLOW_S;
    } else if (tunnel_node_flow_left > 0) {
        tunnel_node_flow_left--;
    }
    tunnel_node_flow_reports = 0;
    tunnel_node_share_antenna();
#endif
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        tunnel_node_device_t *device = &tunnel_node_devices[i];
        if (!device->used) {
            continue;
        }
        bd_addr_type_t type = device->transport == TUNNEL_TRANSPORT_CLASSIC
                                  ? BD_ADDR_TYPE_ACL
                                  : (bd_addr_type_t)device->address_type;
        hci_connection_t *link = hci_connection_for_bd_addr_and_type(device->address, type);
        if (link == NULL) {
            continue;
        }
        device->rssi_handle = link->con_handle;
        gap_read_rssi(link->con_handle); // answered by GAP_EVENT_RSSI_MEASUREMENT
    }
    btstack_run_loop_set_timer(timer, TUNNEL_NODE_RSSI_MS);
    btstack_run_loop_add_timer(timer);
}

static void tunnel_node_on_rssi(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET || hci_event_packet_get_type(packet) != GAP_EVENT_RSSI_MEASUREMENT) {
        return;
    }
    hci_con_handle_t handle = gap_event_rssi_measurement_get_con_handle(packet);
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        if (tunnel_node_devices[i].used && tunnel_node_devices[i].rssi_handle == handle) {
            tunnel_node_device_t *device = &tunnel_node_devices[i];
            int8_t rssi            = (int8_t)gap_event_rssi_measurement_get_rssi(packet);
            device->rssi           = rssi;
            tunnel_node_payload[0] = (uint8_t)i;
            tunnel_node_payload[1] = (uint8_t)rssi;
            tunnel_node_send(TUNNEL_TYPE_LINK_QUALITY, 2, time_us_32());
            // The same reading drives the handoff check (§14).
            room_link_rssi((uint8_t)i, device->transport, device->address, handle, rssi);
        }
    }
}

static void tunnel_node_rssi_start(void)
{
    if (tunnel_node_rssi_started) {
        return;
    }
    tunnel_node_rssi_started               = true;
    tunnel_node_rssi_events.callback = tunnel_node_on_rssi;
    hci_add_event_handler(&tunnel_node_rssi_events);
    btstack_run_loop_set_timer_handler(&tunnel_node_rssi_timer, tunnel_node_rssi_tick);
    btstack_run_loop_set_timer(&tunnel_node_rssi_timer, TUNNEL_NODE_RSSI_MS);
    btstack_run_loop_add_timer(&tunnel_node_rssi_timer);
}

static void tunnel_node_send_radio(void)
{
    tunnel_node_payload[0] = radio_enabled() ? 1 : 0;
    tunnel_node_send(TUNNEL_TYPE_BLUETOOTH_STATE, 1, time_us_32());
}

// =============================================================================
// Node settings and actions (§13)
// =============================================================================

enum { TUNNEL_NODE_RESTART_MS = 300 };
static btstack_timer_source_t tunnel_node_restart_timer;

// Every setting this node supports, with its value. Transmit power only
// where the radio can set it (the ESP32): the CYW43439 has no documented
// way to (see protocol/tunnel.md §13).
//
// The PC node (firmware/pc) has no light, no BOOTSEL button and no beacon to
// find the service by: it lists none of the three, and
// tunnel_node_on_settings() skips them there like keys it doesn't know.
static void tunnel_node_send_settings(void)
{
    const node_settings_room_t *room = node_settings_room();
    const uint8_t values[][2] = {
        {TUNNEL_SETTING_MAX_DEVICES, node_settings_max_devices()},
#if !BLUETEETH_PC
        {TUNNEL_SETTING_STATUS_LIGHT, node_settings_light()},
#endif
        {TUNNEL_SETTING_WEAK_BELOW, (uint8_t)room->weak_below},
        {TUNNEL_SETTING_REFUSE_FOR, room->refuse_s},
        {TUNNEL_SETTING_HANDOFF_BELOW, (uint8_t)room->handoff_below},
        {TUNNEL_SETTING_HANDOFF_FOR, room->handoff_s},
        {TUNNEL_SETTING_HANDOFF_COOL, room->cooldown_s},
        {TUNNEL_SETTING_HANDOFF_KINDS, node_settings_handoff_kinds()},
#if !BLUETEETH_PC
        {TUNNEL_SETTING_BOOTSEL_PAIRING, node_settings_bootsel_pairing() ? 1 : 0},
#endif
        {TUNNEL_SETTING_UNKNOWN_DEVICES, node_settings_unknown_devices()},
#if !BLUETEETH_PC
        {TUNNEL_SETTING_FIND_SERVICE, node_settings_find_service() ? 1 : 0},
#endif
#if BLUETEETH_WIFI
        {TUNNEL_SETTING_STATUS_PAGE, node_settings_status_page() ? 1 : 0},
#endif
#if BLUETEETH_TX_POWER
        {TUNNEL_SETTING_TX_POWER, (uint8_t)node_settings_tx_power()},
#endif
#if BLUETEETH_CONSOLE_USB
        {TUNNEL_SETTING_USB_PORT, node_settings_usb_port()},
#endif
    };
    size_t used = 0;
    for (size_t i = 0; i < sizeof values / sizeof values[0]; i++) {
        tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used, values[i][0],
                            &values[i][1], 1);
    }
#if BLUETEETH_WIFI
    const uint16_t rest        = node_settings_rest_after();
    const uint8_t  rest_u16[2] = {(uint8_t)rest, (uint8_t)(rest >> 8)};
    tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used,
                        TUNNEL_SETTING_REST_AFTER, rest_u16, sizeof rest_u16);
    const char *room_name = node_settings_room_name();
    tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used,
                        TUNNEL_SETTING_ROOM_NAME, (const uint8_t *)room_name, (uint8_t)strlen(room_name));
#endif
#if BLUETEETH_LIGHT_HW
    uint8_t              fitted[LIGHT_FITTED_LEN];
    const light_fitted_t now = node_settings_light_fitted();
    light_fitted_to_bytes(&now, fitted);
    tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used,
                        TUNNEL_SETTING_LIGHT_FITTED, fitted, sizeof fitted);
    const uint8_t level = node_settings_light_level();
    tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used,
                        TUNNEL_SETTING_LIGHT_LEVEL, &level, 1);
#endif
#if BLUETEETH_CONSOLE_USB
    uint8_t               shown[CONSOLE_KINDS_VALUE_SIZE];
    const console_kinds_t kinds = node_settings_console_kinds();
    console_kinds_write(&kinds, shown);
    tunnel_settings_put(tunnel_node_payload, sizeof tunnel_node_payload, &used,
                        TUNNEL_SETTING_CONSOLE_KINDS, shown, sizeof shown);
#endif
    tunnel_node_send(TUNNEL_TYPE_NODE_SETTINGS, used, time_us_32());
}

static void tunnel_node_on_restart(btstack_timer_source_t *timer)
{
    (void)timer;
#if BLUETEETH_OTA
    resets_planned(RESET_PLANNED_WINDOW);
#endif
#if BLUETEETH_WIFI && !BLUETEETH_ESP32
    wifi_leave_for_restart();
#endif
    watchdog_reboot(0, 0, 0);
}

static void tunnel_node_restart_later(void)
{
    btstack_run_loop_remove_timer(&tunnel_node_restart_timer); // asked twice
    btstack_run_loop_set_timer_handler(&tunnel_node_restart_timer, &tunnel_node_on_restart);
    btstack_run_loop_set_timer(&tunnel_node_restart_timer, TUNNEL_NODE_RESTART_MS);
    btstack_run_loop_add_timer(&tunnel_node_restart_timer);
}

#if BLUETEETH_CONSOLE_USB
void tunnel_node_tell_settings(void)
{
    tunnel_node_send_settings();
}

void tunnel_node_restart_in(uint32_t ms)
{
    tunnel_node_restart_later();
    btstack_run_loop_remove_timer(&tunnel_node_restart_timer);
    btstack_run_loop_set_timer(&tunnel_node_restart_timer, ms);
    btstack_run_loop_add_timer(&tunnel_node_restart_timer);
}

// The USB port for a computer or a console. Returns whether to restart: only
// a console's node made a computer's. A computer's is a console's from its
// next start: see console_node_switch(). It's reached over Wi-Fi alone then, so
// that has to work right now (docs/console-usb-plan.md §3.1).
static bool tunnel_node_set_usb_port(uint8_t port)
{
    if (port == node_settings_usb_port()) {
        return false;
    }
    if (port == TUNNEL_USB_PORT_CONSOLE && !(net_link_configured() && wifi_sta_link_up())) {
        tunnel_node_send_log(TUNNEL_LOG_WARNING,
                             "the USB port stays a computer's: it isn't connected to Wi-Fi");
        return false;
    }
    bool pad = pad_node_on() || port == TUNNEL_USB_PORT_BLUETOOTH;
    return node_settings_set_usb_port(port) && (console_node_on() || pad);
}
#endif

// Applies the entries it knows (values out of range are skipped, like
// unknown keys), then answers with the full list.
static void tunnel_node_on_settings(const tunnel_frame_t *frame)
{
    if (!tunnel_settings_valid(frame->payload, frame->length)) {
        tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        return;
    }
    bool                     restart = false;
    tunnel_settings_reader_t reader;
    uint8_t                  key;
    uint8_t                  length;
    const uint8_t           *value;
    tunnel_settings_start(&reader, frame->payload, frame->length);
    while (tunnel_settings_next(&reader, &key, &length, &value)) {
        switch (key) {
        case TUNNEL_SETTING_MAX_DEVICES:
            if (length == 1) {
                node_settings_set_max_devices(value[0]);
            }
            break;
#if !BLUETEETH_PC
        case TUNNEL_SETTING_STATUS_LIGHT:
            if (length == 1) {
                node_settings_set_light(value[0]); // out of range: skipped
            }
            break;
#endif
#if BLUETEETH_WIFI
        case TUNNEL_SETTING_REST_AFTER:
            if (length == 2) {
                // Out of range: skipped.
                node_settings_set_rest_after((uint16_t)(value[0] | (value[1] << 8)));
            }
            break;
#endif
        case TUNNEL_SETTING_HANDOFF_KINDS:
            if (length == 1) {
                node_settings_set_handoff_kinds(value[0]); // out of range: skipped
            }
            break;
        case TUNNEL_SETTING_WEAK_BELOW:
        case TUNNEL_SETTING_REFUSE_FOR:
        case TUNNEL_SETTING_HANDOFF_BELOW:
        case TUNNEL_SETTING_HANDOFF_FOR:
        case TUNNEL_SETTING_HANDOFF_COOL:
            if (length == 1) {
                node_settings_set_room(key, value[0]); // out of range: skipped
            }
            break;
#if !BLUETEETH_PC
        case TUNNEL_SETTING_BOOTSEL_PAIRING:
            if (length == 1 && value[0] <= 1) {
                node_settings_set_bootsel_pairing(value[0] == 1);
            }
            break;
#endif
        case TUNNEL_SETTING_UNKNOWN_DEVICES:
            if (length == 1) {
                node_settings_set_unknown_devices(value[0]); // out of range: skipped
            }
            break;
#if !BLUETEETH_PC
        case TUNNEL_SETTING_FIND_SERVICE:
            if (length == 1 && value[0] <= 1) {
                node_settings_set_find_service(value[0] == 1);
            }
            break;
#endif
#if BLUETEETH_WIFI
        case TUNNEL_SETTING_STATUS_PAGE:
            if (length == 1 && value[0] <= 1) {
                node_settings_set_status_page(value[0] == 1);
                node_page_setting_changed();
            }
            break;
        case TUNNEL_SETTING_ROOM_NAME:
            node_settings_set_room_name((const char *)value, length); // bad text: skipped
            break;
#endif
#if BLUETEETH_LIGHT_HW
        case TUNNEL_SETTING_LIGHT_FITTED: {
            light_fitted_t fitted;
            // One this board can't use (a pin the radio chip has, two
            // colours on one PWM output) is skipped, like a value out of range.
            if (light_fitted_from_bytes(value, length, &fitted) && light_fitted_ok(&fitted)) {
                node_settings_set_light_fitted(&fitted);
                light_begin();
            }
            break;
        }
        case TUNNEL_SETTING_LIGHT_LEVEL:
            if (length == 1) {
                node_settings_set_light_level(value[0]); // out of range: skipped
            }
            break;
#endif
#if BLUETEETH_CONSOLE_USB
        case TUNNEL_SETTING_USB_PORT:
            if (length == 1) {
                restart = tunnel_node_set_usb_port(value[0]) || restart;
            }
            break;
        case TUNNEL_SETTING_CONSOLE_KINDS: {
            console_kinds_t kinds; // one it doesn't know is skipped
            if (console_kinds_read(value, length, &kinds)) {
                restart = (node_settings_set_console_kinds(&kinds) && console_node_on()) || restart;
            }
            break;
        }
#endif
        case TUNNEL_ACTION_IDENTIFY:
            if (length == 1 && value[0] >= 1) {
                node_settings_identify(value[0]);
            }
            break;
        case TUNNEL_ACTION_RESTART:
            restart = true;
            break;
#if BLUETEETH_TX_POWER
        case TUNNEL_SETTING_TX_POWER:
            if (length == 1) {
                node_settings_set_tx_power((int8_t)value[0]); // the nearest step
                radio_tx_power_apply(false);
            }
            break;
#endif
        default:
            break; // unknown, or transmit power where the radio can't set it
        }
    }
    tunnel_node_send_settings();
    if (restart) {
        // After the answer has had time to leave.
        printf("[tunnel] restarting (Nodes page)\n");
        tunnel_node_restart_later();
    }
}

// =============================================================================
// The shared identity (§15)
// =============================================================================

enum {
    TUNNEL_NODE_IDENTITY_SOON_MS = 200,  // bond changes come in bursts (BONDS_GET)
    TUNNEL_NODE_IDENTITY_POLL_MS = 1000, // while the keys aren't ready yet
};
static btstack_timer_source_t tunnel_node_identity_timer;
static tunnel_identity_t      tunnel_node_identity_sent;
static bool                   tunnel_node_identity_valid; // something sent since SYNC
static bool                   tunnel_node_identity_bonds_known;
static uint8_t                tunnel_node_identity_bonds;

#if BLUETEETH_PC
// pc_address.c: fills `address` with the address the radio has, if that is known; false if not.
extern bool pc_address_actual(uint8_t address[6]);
extern void pc_address_recheck(void);
#endif

// Read afresh each time (SYNC can come before any start-up code has run).
static void tunnel_node_identity_read(tunnel_identity_t *identity)
{
    if (!tunnel_node_identity_bonds_known) {
        int bonds                        = bonds_count();
        tunnel_node_identity_bonds       = (uint8_t)(bonds > 255 ? 255 : bonds);
        tunnel_node_identity_bonds_known = true;
    }
    identity_address(identity->active);
#if BLUETEETH_PC
    // The PC adapter may not have taken the wanted address: report the one the radio really has, once known.
    pc_address_actual(identity->active);
#endif
    identity_factory_address(identity->factory);
    identity->flags = (uint8_t)((identity_imported() ? TUNNEL_IDENTITY_FLAG_IMPORTED : 0) |
                                (identity_keys_ready() ? TUNNEL_IDENTITY_FLAG_KEYS_READY : 0));
    identity->bonds = tunnel_node_identity_bonds;
}

static void tunnel_node_on_identity_timer(btstack_timer_source_t *timer);

// Sets the handler each time: a PC node gets here when its radio comes on, before any SYNC.
static void tunnel_node_identity_arm(uint32_t ms)
{
    btstack_run_loop_remove_timer(&tunnel_node_identity_timer);
    btstack_run_loop_set_timer_handler(&tunnel_node_identity_timer, &tunnel_node_on_identity_timer);
    btstack_run_loop_set_timer(&tunnel_node_identity_timer, ms);
    btstack_run_loop_add_timer(&tunnel_node_identity_timer);
}

// Sends IDENTITY if `always` or it changed since the last one; keeps looking
// once a second until the keys are ready.
static void tunnel_node_send_identity(bool always)
{
    tunnel_identity_t identity;
    tunnel_node_identity_read(&identity);
    if (always || !tunnel_node_identity_valid ||
        memcmp(&identity, &tunnel_node_identity_sent, sizeof identity) != 0) {
        size_t length =
            tunnel_identity_encode(&identity, tunnel_node_payload, sizeof tunnel_node_payload);
        tunnel_node_send(TUNNEL_TYPE_IDENTITY, length, time_us_32());
        tunnel_node_identity_sent  = identity;
        tunnel_node_identity_valid = true;
    }
    if ((identity.flags & TUNNEL_IDENTITY_FLAG_KEYS_READY) == 0) {
        tunnel_node_identity_arm(TUNNEL_NODE_IDENTITY_POLL_MS);
    }
}

static void tunnel_node_on_identity_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    tunnel_node_send_identity(false);
}

// Bonds changed: count them again shortly, and say so if it changed.
static void tunnel_node_identity_soon(void)
{
    tunnel_node_identity_bonds_known = false;
    if (tunnel_node_identity_valid) {
        tunnel_node_identity_arm(TUNNEL_NODE_IDENTITY_SOON_MS);
    }
}

// IDENTITY_RECORD: the identity with its keys, or an empty payload while the
// keys aren't ready. Keys: wiped from every buffer once sent.
static void tunnel_node_on_identity_get(void)
{
    bond_identity_t identity;
    size_t          length = 0;
    if (identity_current(&identity)) {
        length = tunnel_identity_record_encode(&identity, tunnel_node_payload,
                                               sizeof tunnel_node_payload);
    }
    memset(&identity, 0, sizeof identity);
    tunnel_node_send(TUNNEL_TYPE_IDENTITY_RECORD, length, time_us_32());
    memset(tunnel_node_payload, 0, TUNNEL_IDENTITY_RECORD_LEN);
    memset(tunnel_node_frame, 0, sizeof tunnel_node_frame);
}

static uint8_t tunnel_node_identity_push(const tunnel_frame_t *frame)
{
    bond_identity_t pushed;
    bond_identity_t current;
    if (!tunnel_identity_record_decode(frame->payload, frame->length, &pushed)) {
        return TUNNEL_IDENTITY_MALFORMED;
    }
    uint8_t status;
    if (pairing_busy()) {
        status = TUNNEL_IDENTITY_PAIRING;
    } else if (identity_current(&current) && memcmp(&pushed, &current, sizeof pushed) == 0) {
        status = TUNNEL_IDENTITY_APPLIED; // already stored: nothing to do
#if BLUETEETH_PC
        pc_address_recheck(); // but the adapter may have another address still: try again
#endif
    } else if (!identity_import(&pushed)) {
        tunnel_node_send_log(TUNNEL_LOG_ERROR, "couldn't store the pushed identity");
        status = TUNNEL_IDENTITY_MALFORMED;
    } else {
        // Not started yet counts as applied: start-up powers on with it.
        status = !radio_enabled() ? TUNNEL_IDENTITY_STORED : TUNNEL_IDENTITY_APPLIED;
        printf("[id] shared identity %s stored from the service%s\n",
               bd_addr_to_str(pushed.address),
               status == TUNNEL_IDENTITY_STORED ? "; applies when Bluetooth is switched on"
                                                : "; restarting Bluetooth");
        if (status == TUNNEL_IDENTITY_APPLIED) {
            radio_restart();
        }
    }
    memset(&pushed, 0, sizeof pushed);
    memset(&current, 0, sizeof current);
    return status;
}

static void tunnel_node_on_identity_push(const tunnel_frame_t *frame)
{
    tunnel_node_payload[0] = tunnel_node_identity_push(frame);
    tunnel_node_send(TUNNEL_TYPE_IDENTITY_PUSHED, 1, time_us_32());
    tunnel_node_send_identity(true);
}

void flash_bank_report(int *failures, int *last_error);

static void tunnel_node_send_storage_report(void)
{
    int  read, value, failures, last_error;
    char text[96];
    radio_start_report(&read, &value);
    flash_bank_report(&failures, &last_error);
    if (failures == 0) {
        return; // only worth a word when a settings write failed
    }
    snprintf(text, sizeof text, "storage: settings writes failed %d time(s) (last error %d); radio flag read %d value %d",
             failures, last_error, read, value);
    tunnel_node_send_log(TUNNEL_LOG_WARNING, text);
}

#if BLUETEETH_WIFI
// SLOTS (§20.4): the key slots' states and fingerprints, never a key.
static void tunnel_node_send_slots(void)
{
    uint8_t link = net_link_frame_from_wifi() ? net_link_slot() : KEY_SLOT_BY_USB;
    net_link_slots_report(link, tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_SLOTS, KEY_SLOTS_REPORT_SIZE, time_us_32());
}

// SLOT_SET and SLOT_DISABLE (§20.4): over USB anyone, over Wi-Fi the link's
// slot (which is in use, or the link wouldn't be open). Answers SLOT_RESULT,
// logs the change (never a key), sends SLOTS, then lets the link reconnect if
// its own slot changed.
static void tunnel_node_on_slot_change(const tunnel_frame_t *frame, bool disable)
{
    uint8_t           by    = net_link_frame_from_wifi() ? net_link_slot() : KEY_SLOT_BY_USB;
    uint8_t           which = 0xFF;
    uint32_t          counter = 0;
    key_slot_status_t status =
        disable ? net_link_slot_disable(by, frame->payload, frame->length, &which, &counter)
                : net_link_slot_set(by, frame->payload, frame->length, &which, &counter);
    tunnel_node_payload[0] = which;
    tunnel_node_payload[1] = (uint8_t)status;
    tunnel_node_payload[2] = (uint8_t)counter;
    tunnel_node_payload[3] = (uint8_t)(counter >> 8);
    tunnel_node_payload[4] = (uint8_t)(counter >> 16);
    tunnel_node_payload[5] = (uint8_t)(counter >> 24);
    // The keys arrived in this frame: wipe them now they're stored.
    if (!disable) {
        net_kx_wipe((uint8_t *)(uintptr_t)frame->payload, frame->length);
    }
    tunnel_node_send(TUNNEL_TYPE_SLOT_RESULT, KEY_SLOT_RESULT_SIZE, time_us_32());

    char text[96];
    char who[12];
    if (by == KEY_SLOT_BY_USB) {
        snprintf(who, sizeof who, "USB");
    } else {
        snprintf(who, sizeof who, "slot %u", by);
    }
    if (status == KEY_SLOT_DONE) {
        snprintf(text, sizeof text, "key slot %u %s by %s (change %lu)", which,
                 disable ? "disabled" : "set", who, (unsigned long)counter);
    } else {
        snprintf(text, sizeof text, "key slot %u: %s refused by the node (status %u, from %s)",
                 which, disable ? "disabling" : "setting", (unsigned)status, who);
    }
    printf("[net] %s\n", text);
    tunnel_node_send_log(status == KEY_SLOT_DONE ? TUNNEL_LOG_INFO : TUNNEL_LOG_WARNING, text);
    tunnel_node_send_slots();
    if (status == KEY_SLOT_DONE) {
        net_link_slot_changed(which);
    }
}
#endif

static void tunnel_node_on_sync(void)
{
    room_on_sync(); // first come until the service sends ARBITRATION
#if BLUETEETH_AUDIO
    audio_play(false, 0); // its packets are numbered anew
#endif
#if BLUETEETH_MIC
    audio_mic_set(false); // until this service asks for it
#endif
#if BLUETEETH_WIFI
    radio_rest_check(true); // Bluetooth on again if it rested
#endif
#if BLUETEETH_OTA
    ota_session_started(); // an update the last session left unfinished
#endif
    tunnel_node_send_hello();
    tunnel_node_send_board();
    tunnel_node_send_radio();
    tunnel_node_send_settings();
    tunnel_node_identity_bonds_known = false; // may have changed while nobody listened
    tunnel_node_send_identity(true);
#if BLUETEETH_WIFI
    tunnel_node_send_slots();
#endif
    tunnel_node_send_storage_report();
#if BLUETEETH_TV
    if (!pad_node_on()) {
        tv_node_on_sync();
    }
#endif
#if BLUETEETH_CONSOLE_USB
    console_node_on_sync();
    if (pad_node_on()) {
        pad_node_on_sync();
    }
#endif
#if BLUETEETH_WIFI
    char net_report[200];
    if (net_link_take_report(net_report, sizeof net_report)) {
        tunnel_node_send_log(TUNNEL_LOG_WARNING, net_report);
    }
#if !BLUETEETH_ESP32
    if (wifi_take_start_report(net_report, sizeof net_report)) {
        tunnel_node_send_log(TUNNEL_LOG_INFO, net_report);
    }
#endif
#endif
#if BLUETEETH_OTA
    if (ota_take_watchdog_restart()) {
        tunnel_node_send_log(TUNNEL_LOG_WARNING,
                             "restarted by the watchdog: the node had stopped responding");
    }
    // Why this boot started, once per boot (docs/ota.md, "extra resets").
    static bool resets_sent;
    if (!resets_sent) {
        resets_sent = true;
        char text[TUNNEL_MAX_LOG_TEXT + 1];
        bool unexpected = resets_report(text, sizeof text);
        tunnel_node_send_log(unexpected ? TUNNEL_LOG_WARNING : TUNNEL_LOG_INFO, text);
    }
    resets_note(RESET_STATE_SERVICE);
    ota_service_reached(); // a new image on trial is working: keep it
#endif
#if BLUETEETH_WIFI
    tunnel_node_send_wifi_status();
    if (net_link_frame_from_wifi()) {
        wifi_change_service_reached();
    }
    tunnel_node_send_wifi_change();
#endif
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        if (tunnel_node_devices[i].used) {
            tunnel_node_send_connected((uint8_t)i);
        }
    }
}

#if BLUETEETH_AUDIO
static void tunnel_node_on_audio(const tunnel_frame_t *frame)
{
    if (frame->type == TUNNEL_TYPE_AUDIO_WATCH) {
        if (!audio_watch_set(frame->payload, frame->length)) {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        return;
    }
    if (frame->type == TUNNEL_TYPE_AUDIO_CALL) {
        uint8_t address[TUNNEL_ADDRESS_LEN];
        if (tunnel_address_decode(frame->payload, frame->length, address)) {
            audio_call(address);
        } else {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        return;
    }
    uint8_t             dev = frame->length > 0 ? frame->payload[0] : TUNNEL_NODE_MAX_DEVICES;
    bool                playing;
    uint16_t            keep_ms;
    tunnel_audio_data_t data;
    if (dev >= TUNNEL_NODE_MAX_DEVICES || !tunnel_node_devices[dev].used ||
        tunnel_node_devices[dev].kind != HID_KIND_AUDIO) {
        // Sound for one that has just gone is nothing to report.
        if (frame->type != TUNNEL_TYPE_AUDIO_DATA && frame->type != TUNNEL_TYPE_AUDIO_VOICE) {
            tunnel_node_send_error(TUNNEL_ERROR_NO_DEVICE, frame);
        }
        return;
    }
    if (frame->type == TUNNEL_TYPE_AUDIO_DATA &&
        tunnel_audio_data_decode(frame->payload, frame->length, &data)) {
        audio_data(&data);
    } else if (frame->type == TUNNEL_TYPE_AUDIO_PLAY &&
               tunnel_audio_play_decode(frame->payload, frame->length, &dev, &playing, &keep_ms)) {
        audio_play(playing, keep_ms);
    } else if (frame->type == TUNNEL_TYPE_AUDIO_VOLUME &&
               frame->length >= TUNNEL_AUDIO_VOLUME_LEN) {
        audio_set_volume(frame->payload[1]);
#if BLUETEETH_MIC
    } else if (frame->type == TUNNEL_TYPE_AUDIO_MIC && frame->length >= TUNNEL_AUDIO_MIC_LEN) {
        audio_mic_set(frame->payload[1] != TUNNEL_MIC_CLOSED);
    } else if (frame->type == TUNNEL_TYPE_AUDIO_VOICE &&
               frame->length == TUNNEL_AUDIO_VOICE_HEAD + TUNNEL_AUDIO_VOICE_LEN) {
        audio_mic_voice(&frame->payload[TUNNEL_AUDIO_VOICE_HEAD]);
#endif
    } else {
        tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
    }
}

void tunnel_node_audio_status(const tunnel_audio_status_t *status)
{
    int dev = tunnel_node_find(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID);
    if (dev < 0) {
        return;
    }
    tunnel_audio_status_t filled = *status;
    filled.dev                   = (uint8_t)dev;
    size_t length =
        tunnel_audio_status_encode(&filled, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_AUDIO_STATUS, length, time_us_32());
}

void tunnel_node_audio_volume(uint8_t volume)
{
    int dev = tunnel_node_find(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID);
    if (dev < 0) {
        return;
    }
    tunnel_node_payload[0] = (uint8_t)dev;
    tunnel_node_payload[1] = volume;
    tunnel_node_send(TUNNEL_TYPE_AUDIO_VOLUME, TUNNEL_AUDIO_VOLUME_LEN, time_us_32());
}

void tunnel_node_audio_heard(const uint8_t address[6], int8_t rssi, bool taken)
{
    memcpy(tunnel_node_payload, address, TUNNEL_ADDRESS_LEN);
    tunnel_node_payload[6] = (uint8_t)rssi;
    tunnel_node_payload[7] = taken ? 1 : 0;
    tunnel_node_send(TUNNEL_TYPE_AUDIO_HEARD, TUNNEL_AUDIO_HEARD_LEN, time_us_32());
}

void tunnel_node_audio_changed(void)
{
#if BLUETEETH_WIFI
    tunnel_node_share_antenna();
#endif
}
#endif

#if BLUETEETH_MIC
void tunnel_node_audio_mic(uint8_t state, uint8_t reason)
{
    int dev = tunnel_node_find(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID);
    if (dev < 0) {
        return;
    }
    tunnel_node_payload[0] = (uint8_t)dev;
    tunnel_node_payload[1] = state;
    tunnel_node_payload[2] = reason;
    tunnel_node_send(TUNNEL_TYPE_AUDIO_MIC, TUNNEL_AUDIO_MIC_LEN, time_us_32());
}

void tunnel_node_audio_voice(uint16_t number, bool damaged, const uint8_t *frame)
{
    int dev = tunnel_node_find(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID);
    if (dev < 0) {
        return;
    }
    tunnel_node_payload[0] = (uint8_t)dev;
    little_endian_store_16(tunnel_node_payload, 1, number);
    tunnel_node_payload[3] = damaged ? 1 : 0;
    memcpy(&tunnel_node_payload[TUNNEL_AUDIO_VOICE_HEAD], frame, TUNNEL_AUDIO_VOICE_LEN);
    tunnel_node_send(TUNNEL_TYPE_AUDIO_VOICE, TUNNEL_AUDIO_VOICE_HEAD + TUNNEL_AUDIO_VOICE_LEN,
                     time_us_32());
}

void tunnel_node_radio_lost(const char *why)
{
    tunnel_node_log(TUNNEL_LOG_WARNING, why);
    tunnel_node_restart_later();
}
#endif

static void tunnel_node_on_ping(const tunnel_frame_t *frame)
{
    tunnel_ping_t ping;
    if (!tunnel_ping_decode(frame->payload, frame->length, &ping)) {
        tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        return;
    }
    ping.ping_time = frame->timestamp;
    size_t length  = tunnel_pong_encode(&ping, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_PONG, length, time_us_32());
}

static void tunnel_node_on_output(const tunnel_frame_t *frame)
{
    tunnel_output_report_t report;
    if (!tunnel_output_report_decode(frame->payload, frame->length, &report)) {
        tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        return;
    }
    if (report.dev >= TUNNEL_NODE_MAX_DEVICES || !tunnel_node_devices[report.dev].used) {
        tunnel_node_send_error(TUNNEL_ERROR_NO_DEVICE, frame);
        return;
    }
    tunnel_node_device_t *device = &tunnel_node_devices[report.dev];

    // The protocol puts the report ID first when the device uses IDs;
    // BTstack takes it separately.
    int            report_id = TUNNEL_NODE_NO_ID;
    const uint8_t *data      = report.report;
    uint16_t       length    = report.length;
    if (device->uses_report_ids) {
        report_id = data[0];
        data++;
        length--;
    }
    bool type_ok =
        report.report_type == TUNNEL_REPORT_OUTPUT || report.report_type == TUNNEL_REPORT_FEATURE;
    if (!type_ok || length > TUNNEL_NODE_MAX_OUTPUT) {
        tunnel_node_send_error(TUNNEL_ERROR_REPORT_REFUSED, frame);
        return;
    }
    memcpy(device->output, data, length);

    bool sent;
    if (device->transport == TUNNEL_TRANSPORT_CLASSIC) {
        sent = hid_classic_send_report(device->id, report.report_type, report_id, device->output,
                                       (uint8_t)length);
    } else if (switch2_is_id(device->id)) {
        sent = report.report_type == TUNNEL_REPORT_OUTPUT && report_id >= 0 &&
               switch2_send_report(device->id, (uint8_t)report_id, device->output, length);
    } else {
        sent = hid_le_send_report(device->id, report.report_type, report_id, device->output,
                                  (uint8_t)length);
    }
    if (!sent) {
        tunnel_node_send_error(TUNNEL_ERROR_REPORT_REFUSED, frame);
    }
}

static void tunnel_node_send_reply(uint8_t dev, uint16_t request, uint8_t status,
                                   uint8_t report_type, const uint8_t *report, uint16_t length)
{
    tunnel_report_reply_t reply = {.dev         = dev,
                                   .request     = request,
                                   .status      = status,
                                   .report_type = report_type,
                                   .length      = length,
                                   .report      = report};
    size_t                size =
        tunnel_report_reply_encode(&reply, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_REPORT_REPLY, size, time_us_32());
}

static void tunnel_node_on_get_timeout(btstack_timer_source_t *timer)
{
    tunnel_node_device_t *device = btstack_run_loop_get_timer_context(timer);
    if (!device->used || !device->get_pending) {
        return;
    }
    device->get_pending = false;
    tunnel_node_send_reply((uint8_t)(device - tunnel_node_devices), device->get_request,
                           TUNNEL_REPLY_TIMED_OUT, device->get_type, NULL, 0);
}

static void tunnel_node_on_get_report(const tunnel_frame_t *frame)
{
    tunnel_get_report_t request;
    if (!tunnel_get_report_decode(frame->payload, frame->length, &request)) {
        tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        return;
    }
    if (request.dev >= TUNNEL_NODE_MAX_DEVICES || !tunnel_node_devices[request.dev].used) {
        tunnel_node_send_error(TUNNEL_ERROR_NO_DEVICE, frame);
        return;
    }
    tunnel_node_device_t *device = &tunnel_node_devices[request.dev];
    uint8_t               status;
    if (device->get_pending) {
        status = TUNNEL_REPLY_BUSY;
    } else if (request.report_type < TUNNEL_REPORT_INPUT ||
               request.report_type > TUNNEL_REPORT_FEATURE) {
        status = TUNNEL_REPLY_NO_SUCH;
    } else if (device->transport == TUNNEL_TRANSPORT_CLASSIC) {
        int report_id = device->uses_report_ids ? request.report_id : TUNNEL_NODE_NO_ID;
        status        = hid_classic_get_report(device->id, request.report_type, report_id);
    } else if (switch2_is_id(device->id)) {
        status = TUNNEL_REPLY_NO_SUCH; // nothing to read: it all comes as notifications
    } else {
        status = hid_le_get_report(device->id, request.report_type, request.report_id);
    }
    if (status != TUNNEL_REPLY_OK) {
        tunnel_node_send_reply(request.dev, request.request, status, request.report_type, NULL, 0);
        return;
    }
    device->get_pending = true;
    device->get_type    = request.report_type;
    device->get_id      = request.report_id;
    device->get_request = request.request;
    btstack_run_loop_set_timer_handler(&device->get_timer, &tunnel_node_on_get_timeout);
    btstack_run_loop_set_timer_context(&device->get_timer, device);
    btstack_run_loop_set_timer(&device->get_timer, TUNNEL_NODE_GET_TIMEOUT_MS);
    btstack_run_loop_add_timer(&device->get_timer);
}

// =============================================================================
// Public API: device events
// =============================================================================

void tunnel_node_device_up(uint8_t transport, uint16_t id, uint8_t address_type,
                           const uint8_t address[TUNNEL_ADDRESS_LEN], const tunnel_node_ids_t *ids,
                           const char *name, const uint8_t *descriptor, uint16_t descriptor_length)
{
    if (descriptor == NULL || descriptor_length == 0) {
        tunnel_node_send_log(TUNNEL_LOG_ERROR, "device connected without a report descriptor");
        return;
    }
    int dev = tunnel_node_find(transport, id);
    if (dev < 0) {
        dev = tunnel_node_free_slot();
        if (dev >= 0) {
            tunnel_node_devices[dev].generation++;
        }
    }
    if (dev < 0) {
        tunnel_node_send_log(TUNNEL_LOG_ERROR, "device table full; device not announced");
        return;
    }
    tunnel_node_device_t *device = &tunnel_node_devices[dev];
    device->used                 = true;
    device->transport            = transport;
    device->id                   = id;
    device->address_type         = address_type;
    memcpy(device->address, address, TUNNEL_ADDRESS_LEN);
    device->rssi_handle = HCI_CON_HANDLE_INVALID;
    device->rssi        = 0;
    tunnel_node_rssi_start();
    device->uses_report_ids = btstack_hid_report_id_declared(descriptor, descriptor_length);
    if (ids != NULL) {
        device->ids = *ids;
    } else {
        memset(&device->ids, 0, sizeof device->ids); // TUNNEL_ID_SOURCE_UNKNOWN
    }
    // The same rules as the service's (protocol/hid-kind-vectors.txt).
    device->kind =
        hid_kind_classify(descriptor, descriptor_length, device->ids.source, device->ids.vendor_id);
    room_link_up((uint8_t)dev, device->kind);
    device->name_length = tunnel_node_name_length(name);
    memcpy(device->name, name == NULL ? "" : name, device->name_length);
    printf("[tunnel] dev %d: %s %s \"%.*s\", IDs %04x:%04x (source %u), descriptor %u bytes, "
           "%s, %s\n",
           dev, transport == TUNNEL_TRANSPORT_CLASSIC ? "classic" : "le",
           bd_addr_to_str(device->address), (int)device->name_length, device->name,
           device->ids.vendor_id, device->ids.product_id, (unsigned)device->ids.source,
           (unsigned)descriptor_length, device->uses_report_ids ? "report IDs" : "no report IDs",
           hid_kind_name(device->kind));
    tunnel_node_send_connected((uint8_t)dev);
    pairing_device_up(device->address);
#if BLUETEETH_WIFI
    tunnel_node_share_antenna();
#endif
}

void tunnel_node_device_report(uint8_t transport, uint16_t id, const uint8_t *report,
                               uint16_t length)
{
    uint32_t arrived = time_us_32();
    int      dev     = tunnel_node_find(transport, id);
    if (dev < 0) {
        return; // not announced yet (or couldn't be)
    }
    if (transport == TUNNEL_TRANSPORT_LE && !tunnel_node_devices[dev].uses_report_ids &&
        length > 0) {
        report++; // BTstack's added report ID
        length--;
    }
    if (length == 0) {
        return;
    }
#if BLUETEETH_WIFI
    tunnel_node_flow_reports++;
    const tunnel_node_device_t *device = &tunnel_node_devices[dev];
    if (device->batched && net_link_input((uint8_t)dev, device->generation,
                                          tunnel_node_is_state(device, report[0]), arrived, report,
                                          length)) {
        return;
    }
#endif
    tunnel_input_report_t message = {.dev = (uint8_t)dev, .length = length, .report = report};
    size_t                size =
        tunnel_input_report_encode(&message, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_INPUT_REPORT, size, arrived);
}

void tunnel_node_device_down(uint8_t transport, uint16_t id, uint8_t reason)
{
    int dev = tunnel_node_find(transport, id);
    if (dev < 0) {
        return;
    }
    tunnel_node_devices[dev].used = false;
    if (tunnel_node_devices[dev].get_pending) {
        tunnel_node_devices[dev].get_pending = false; // DEV_DISCONNECTED answers it
        btstack_run_loop_remove_timer(&tunnel_node_devices[dev].get_timer);
    }
    printf("[tunnel] dev %d: gone\n", dev);
    tunnel_dev_disconnected_t message = {.dev = (uint8_t)dev, .reason = reason};
    size_t                    length =
        tunnel_dev_disconnected_encode(&message, tunnel_node_payload, sizeof tunnel_node_payload);
    tunnel_node_send(TUNNEL_TYPE_DEV_DISCONNECTED, length, time_us_32());
#if BLUETEETH_WIFI
    tunnel_node_share_antenna();
#endif
}

void tunnel_node_device_got_report(uint8_t transport, uint16_t id, uint8_t status,
                                   const uint8_t *report, uint16_t length)
{
    int dev = tunnel_node_find(transport, id);
    if (dev < 0 || !tunnel_node_devices[dev].get_pending) {
        return; // timed out already, or gone
    }
    tunnel_node_device_t *device = &tunnel_node_devices[dev];
    device->get_pending          = false;
    btstack_run_loop_remove_timer(&device->get_timer);

    uint16_t size = 0;
    if (status == TUNNEL_REPLY_OK) {
        if (transport == TUNNEL_TRANSPORT_LE && device->uses_report_ids) {
            tunnel_node_reply[size++] = device->get_id;
        }
        if (length > sizeof tunnel_node_reply - size) {
            length = (uint16_t)(sizeof tunnel_node_reply - size);
        }
        if (length > 0) {
            memcpy(tunnel_node_reply + size, report, length);
        }
        size = (uint16_t)(size + length);
    }
    tunnel_node_send_reply((uint8_t)dev, device->get_request, status, device->get_type,
                           tunnel_node_reply, size);
}

// =============================================================================
// Public API: link
// =============================================================================

#if BLUETEETH_CONSOLE_USB
// What only a node that controllers connect to can do (pad_node.h).
static bool tunnel_node_needs_host(uint8_t type)
{
    return type == TUNNEL_TYPE_SCAN_START || type == TUNNEL_TYPE_PAIR ||
           type == TUNNEL_TYPE_PAIR_INPUT || type == TUNNEL_TYPE_CONNECT ||
           type == TUNNEL_TYPE_SWITCH2_WAKE || type == TUNNEL_TYPE_TV_SET ||
           type == TUNNEL_TYPE_TV_INPUT || type == TUNNEL_TYPE_AUDIO_PLAY ||
           type == TUNNEL_TYPE_AUDIO_CALL || type == TUNNEL_TYPE_AUDIO_MIC;
}
#endif

void tunnel_node_on_frame(const tunnel_frame_t *frame)
{
    tunnel_node_frames_received++;
#if BLUETEETH_CONSOLE_USB
    if (pad_node_on()) {
        pad_node_heard();
        if (tunnel_node_needs_host(frame->type)) {
            tunnel_node_send_error(TUNNEL_ERROR_REPORT_REFUSED, frame);
            return;
        }
    }
#endif
    switch (frame->type) {
    case TUNNEL_TYPE_SYNC:
        tunnel_node_on_sync();
        break;
    case TUNNEL_TYPE_PING:
        tunnel_node_on_ping(frame);
        break;
    case TUNNEL_TYPE_OUTPUT_REPORT:
        tunnel_node_on_output(frame);
        break;
    case TUNNEL_TYPE_GET_REPORT:
        tunnel_node_on_get_report(frame);
        break;
#if BLUETEETH_WIFI
    case TUNNEL_TYPE_NET_SETUP:
        // The network link drops these, so this one came over USB.
        tunnel_node_payload[0] = net_link_setup(frame->payload, frame->length) ? 0 : 1;
        tunnel_node_send(TUNNEL_TYPE_NET_SETUP_DONE, 1, time_us_32());
        break;
    case TUNNEL_TYPE_SETUP_NETWORK_GET:
        tunnel_node_send_setup_network();
        break;
    case TUNNEL_TYPE_INPUT_OFFER:
        if (frame->length >= 2) {
            net_link_offer_input((uint16_t)(frame->payload[0] | (frame->payload[1] << 8)));
        }
        break;
    case TUNNEL_TYPE_SLOTS_GET:
        tunnel_node_send_slots();
        break;
    case TUNNEL_TYPE_SLOT_SET:
        tunnel_node_on_slot_change(frame, false);
        break;
    case TUNNEL_TYPE_SLOT_DISABLE:
        tunnel_node_on_slot_change(frame, true);
        break;
    case TUNNEL_TYPE_WIFI_SCAN:
        if (!wifi_scan_start()) {
            tunnel_node_wifi_scan_done(false);
        }
        break;
    case TUNNEL_TYPE_WIFI_CHANGE:
        tunnel_node_on_wifi_change(frame);
        break;
    case TUNNEL_TYPE_WIFI_SETUP: {
        // Like NET_SETUP, the network link drops these: USB only.
        bool ok                = tunnel_node_on_wifi_setup(frame);
        tunnel_node_payload[0] = ok ? 0 : 1;
        tunnel_node_send(TUNNEL_TYPE_WIFI_SETUP_DONE, 1, time_us_32());
        break;
    }
#endif
#if BLUETEETH_OTA
    case TUNNEL_TYPE_UPDATE_BEGIN:
        tunnel_node_send(TUNNEL_TYPE_UPDATE_READY,
                         ota_on_begin(frame->payload, frame->length, tunnel_node_payload),
                         time_us_32());
        break;
    case TUNNEL_TYPE_UPDATE_DATA:
        tunnel_node_send(TUNNEL_TYPE_UPDATE_ACK,
                         ota_on_data(frame->payload, frame->length, tunnel_node_payload),
                         time_us_32());
        break;
    case TUNNEL_TYPE_UPDATE_END:
        tunnel_node_payload[0] = ota_on_end();
        tunnel_node_send(TUNNEL_TYPE_UPDATE_DONE, 1, time_us_32());
        if (tunnel_node_payload[0] == OTA_DONE_OK) {
            // Give UPDATE_DONE time to leave, then restart into the new image.
            btstack_run_loop_set_timer_handler(&tunnel_node_ota_timer, tunnel_node_ota_restart);
            btstack_run_loop_set_timer(&tunnel_node_ota_timer, 300);
            btstack_run_loop_add_timer(&tunnel_node_ota_timer);
        }
        break;
#endif
    case TUNNEL_TYPE_BLUETOOTH_SET:
        if (frame->length == 1 && frame->payload[0] <= 1) {
            radio_set_enabled(frame->payload[0] == 1);
            tunnel_node_send_radio(); // answers even when nothing changed
        } else {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        break;
    case TUNNEL_TYPE_RADIO_WATCH:
        if (frame->length >= 1) {
            radio_watch(frame->payload[0]);
        } else {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        break;
    case TUNNEL_TYPE_CAPTURE_START:
        if (frame->length >= 2) {
            bt_capture(little_endian_read_16(frame->payload, 0));
        } else {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        break;
    case TUNNEL_TYPE_SWITCH2_WAKE:
        if (frame->length >= TUNNEL_SWITCH2_WAKE_LEN) {
            tunnel_switch2_wake_t wake;
            memcpy(wake.address, frame->payload, TUNNEL_ADDRESS_LEN);
            wake.product_id = little_endian_read_16(frame->payload, 6);
            memcpy(wake.host, &frame->payload[8], TUNNEL_ADDRESS_LEN);
            switch2_wake(&wake);
        } else {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        break;
#if BLUETEETH_AUDIO
    case TUNNEL_TYPE_AUDIO_PLAY:
    case TUNNEL_TYPE_AUDIO_DATA:
    case TUNNEL_TYPE_AUDIO_VOLUME:
    case TUNNEL_TYPE_AUDIO_CALL:
    case TUNNEL_TYPE_AUDIO_WATCH:
#if BLUETEETH_MIC
    case TUNNEL_TYPE_AUDIO_MIC:
    case TUNNEL_TYPE_AUDIO_VOICE:
#endif
        tunnel_node_on_audio(frame);
        break;
#endif
#if BLUETEETH_TV
    case TUNNEL_TYPE_TV_SET:
    case TUNNEL_TYPE_TV_INPUT: {
        uint8_t error = tv_node_on_frame(frame);
        if (error != 0) {
            tunnel_node_send_error(error, frame);
        }
        break;
    }
#endif
    case TUNNEL_TYPE_SCAN_START:
    case TUNNEL_TYPE_SCAN_STOP:
    case TUNNEL_TYPE_PAIR:
    case TUNNEL_TYPE_PAIR_INPUT:
    case TUNNEL_TYPE_BOND_DELETE:
    case TUNNEL_TYPE_DEV_DROP:
    case TUNNEL_TYPE_BONDS_GET:
    case TUNNEL_TYPE_BOND_PUSH:
    case TUNNEL_TYPE_UNKNOWN_ANSWER: {
        uint8_t error = pairing_on_frame(frame);
        if (error != 0) {
            tunnel_node_send_error(error, frame);
        }
        break;
    }
    case TUNNEL_TYPE_NODE_SETTINGS:
        tunnel_node_on_settings(frame);
        break;
    case TUNNEL_TYPE_ARBITRATION:
    case TUNNEL_TYPE_CONNECT:
    case TUNNEL_TYPE_HANDOFF_OVERRIDES: {
        uint8_t error = room_on_frame(frame);
        if (error != 0) {
            tunnel_node_send_error(error, frame);
        }
        break;
    }
    case TUNNEL_TYPE_IDENTITY_GET:
        tunnel_node_on_identity_get();
        break;
    case TUNNEL_TYPE_IDENTITY_PUSH:
        tunnel_node_on_identity_push(frame);
        break;
#if BLUETEETH_CONSOLE_USB
    case TUNNEL_TYPE_CONSOLE_INPUT:
        if (!console_node_on_input(frame->payload, frame->length)) {
            tunnel_node_send_error(TUNNEL_ERROR_TOO_SHORT, frame);
        }
        break;
    case TUNNEL_TYPE_PAD_SET:
    case TUNNEL_TYPE_PAD_IDENTITY:
    case TUNNEL_TYPE_PAD_REPORT: {
        uint8_t error = pad_node_on() ? pad_node_on_frame(frame) : TUNNEL_ERROR_UNKNOWN_TYPE;
        if (error != 0) {
            tunnel_node_send_error(error, frame);
        }
        break;
    }
#endif
    case TUNNEL_TYPE_PONG:
    case TUNNEL_TYPE_ERROR:
        break; // the node doesn't ping, and has nothing to retry
    default:
        tunnel_node_send_error(TUNNEL_ERROR_UNKNOWN_TYPE, frame);
        break;
    }
}

bool tunnel_node_service_present(void)
{
#if BLUETEETH_WIFI
    return usb_link_service_present() || net_link_ready();
#else
    return usb_link_service_present();
#endif
}

void tunnel_node_radio_changed(void)
{
    tunnel_node_send_radio();
}

void tunnel_node_identity_changed(void)
{
    tunnel_node_send_identity(false);
}

int tunnel_node_device_list(tunnel_node_device_info_t *out, int max)
{
    int count = 0;
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES && count < max; i++) {
        const tunnel_node_device_t *device = &tunnel_node_devices[i];
        if (!device->used) {
            continue;
        }
        tunnel_node_device_info_t *info = &out[count++];
        info->transport                 = device->transport;
        info->rssi                      = device->rssi;
        memcpy(info->name, device->name, device->name_length);
        info->name[device->name_length] = '\0';
    }
    return count;
}

void tunnel_node_print_status(void)
{
    printf("[tunnel] frames sent %lu, dropped %lu, received %lu, errors sent %lu\n",
           (unsigned long)tunnel_node_frames_sent, (unsigned long)tunnel_node_frames_dropped,
           (unsigned long)tunnel_node_frames_received, (unsigned long)tunnel_node_errors_sent);
    for (int i = 0; i < TUNNEL_NODE_MAX_DEVICES; i++) {
        const tunnel_node_device_t *device = &tunnel_node_devices[i];
        if (device->used) {
            printf("[tunnel] dev %d: %s %s (id %u), %s\n", i,
                   device->transport == TUNNEL_TRANSPORT_CLASSIC ? "classic" : "le",
                   bd_addr_to_str(device->address), (unsigned)device->id,
                   hid_kind_name(device->kind));
        }
    }
    room_print_status();
}
