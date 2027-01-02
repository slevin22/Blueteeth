/*
 * The node's end of the tunnel protocol (protocol/tunnel.md, M4 step 3).
 *
 * Keeps the table of connected Bluetooth HID devices the service is told
 * about, turns their events into DEV_CONNECTED, INPUT_REPORT and
 * DEV_DISCONNECTED frames, and acts on frames from the service (SYNC, PING,
 * OUTPUT_REPORT). Frames go out through usb_link.
 *
 * hid_classic and hid_le call the device functions below in every image;
 * without the USB link (the M1 image) they compile to nothing.
 *
 * Everything runs on the BTstack run loop.
 */

#ifndef TUNNEL_NODE_H
#define TUNNEL_NODE_H

#include <stddef.h>
#include <stdint.h>

#include "tunnel_frame.h"
#include "tunnel_msg.h"

// =============================================================================
// Types
// =============================================================================

// A device's vendor and product IDs, and who assigned them (protocol/tunnel.md
// §4.2: TUNNEL_ID_SOURCE_*).
typedef struct {
    uint8_t  source;
    uint16_t vendor_id;
    uint16_t product_id;
    uint16_t version;
} tunnel_node_ids_t;

// =============================================================================
// Public API: device events (from hid_classic and hid_le)
// =============================================================================

#if BLUETEETH_USB_LINK

// A device is connected and its report descriptor known. `id` is the
// transport's handle for it (the HID cid). `ids` may be NULL if unknown;
// `name` (UTF-8, NUL-terminated) may be NULL or empty. Names over 64 bytes
// are cut at a character boundary.
// `descriptor` is only read during the call; later announcements look it up
// in BTstack again.
void tunnel_node_device_up(uint8_t transport, uint16_t id, uint8_t address_type,
                           const uint8_t address[TUNNEL_ADDRESS_LEN], const tunnel_node_ids_t *ids,
                           const char *name, const uint8_t *descriptor, uint16_t descriptor_length);

// An input report. For LE, `report` always starts with a report ID (BTstack
// adds one); it's removed here if the descriptor doesn't use IDs.
void tunnel_node_device_report(uint8_t transport, uint16_t id, const uint8_t *report,
                               uint16_t length);

// The device went away. `reason` is the HCI reason, 0 if unknown.
void tunnel_node_device_down(uint8_t transport, uint16_t id, uint8_t reason);

// The answer to a GET_REPORT the transport started. `status` is a
// TUNNEL_REPLY_* code; `report` is only read when it's TUNNEL_REPLY_OK.
// Classic reports start with their report ID if the device uses IDs (as the
// device sent them); LE reports never do (the characteristic's value), and
// the ID is added here.
void tunnel_node_device_got_report(uint8_t transport, uint16_t id, uint8_t status,
                                   const uint8_t *report, uint16_t length);

#else

static inline void tunnel_node_device_up(uint8_t transport, uint16_t id, uint8_t address_type,
                                         const uint8_t *address, const tunnel_node_ids_t *ids,
                                         const char *name, const uint8_t *descriptor,
                                         uint16_t descriptor_length)
{
    (void)transport, (void)id, (void)address_type, (void)address, (void)ids, (void)name;
    (void)descriptor, (void)descriptor_length;
}

static inline void tunnel_node_device_report(uint8_t transport, uint16_t id, const uint8_t *report,
                                             uint16_t length)
{
    (void)transport, (void)id, (void)report, (void)length;
}

static inline void tunnel_node_device_down(uint8_t transport, uint16_t id, uint8_t reason)
{
    (void)transport, (void)id, (void)reason;
}

static inline void tunnel_node_device_got_report(uint8_t transport, uint16_t id, uint8_t status,
                                                 const uint8_t *report, uint16_t length)
{
    (void)transport, (void)id, (void)status, (void)report, (void)length;
}

#endif

#if BLUETEETH_AUDIO
// From audio.c, about the device AUDIO_DEVICE_ID: how its sound goes
// (`status->dev` not set), its volume changed on it, and its stream started
// or ended.
void tunnel_node_audio_status(const tunnel_audio_status_t *status);
void tunnel_node_audio_volume(uint8_t volume);
// Headphones that AUDIO_WATCH named were heard, with this signal. Taken:
// others play here.
void tunnel_node_audio_heard(const uint8_t address[6], int8_t rssi, bool taken);
void tunnel_node_audio_changed(void);
#endif

#if BLUETEETH_MIC
// From audio_mic.c, about the same device: how its microphone is, and a frame
// of TUNNEL_AUDIO_VOICE_LEN bytes from it.
void tunnel_node_audio_mic(uint8_t state, uint8_t reason);
void tunnel_node_audio_voice(uint16_t number, bool damaged, const uint8_t *frame);
// The radio works no more: the node restarts, and the service hears why.
void tunnel_node_radio_lost(const char *why);
#endif

// =============================================================================
// Public API: link (from usb_link)
// =============================================================================

// A frame arrived from the service.
void tunnel_node_on_frame(const tunnel_frame_t *frame);

// Wi-Fi or the network link changed: sends WIFI_STATUS (Wi-Fi builds).
// A Wi-Fi scan ended (`ok`) or couldn't start: sends WIFI_SCAN_RESULT.
#if BLUETEETH_WIFI
void tunnel_node_wifi_changed(void);
void tunnel_node_wifi_scan_done(bool ok);
// Sends WIFI_CHANGE_STATE, if the network was ever changed from the window.
void tunnel_node_send_wifi_change(void);
#else
static inline void tunnel_node_wifi_changed(void) {}
#endif

// Whether the service is talking to the node, over USB (it pings several
// times a second) or the network link.
bool tunnel_node_service_present(void);

// Prints the device table and frame counts (console `usb`).
void tunnel_node_print_status(void);

// Bluetooth was switched on or off from the console: tells the service.
void tunnel_node_radio_changed(void);

// The address the radio really has may have changed (PC node: after an address change); sends IDENTITY if it did.
void tunnel_node_identity_changed(void);

// A connected device, for the node's own status page: no address, no keys.
typedef struct {
    uint8_t transport;                 // TUNNEL_TRANSPORT_*
    int8_t  rssi;                      // dBm, 0 not read yet
    char    name[TUNNEL_MAX_NAME + 1]; // as the device gave it (from the air: escape it)
} tunnel_node_device_info_t;

// Fills `out` with up to `max` connected devices; returns how many.
int tunnel_node_device_list(tunnel_node_device_info_t *out, int max);

// A line for the service's log (TUNNEL_LOG_*), if it's there to hear it.
void tunnel_node_log(uint8_t level, const char *text);

#if BLUETEETH_CONSOLE_USB
// Tells the service the node's settings, after one changed here.
void tunnel_node_tell_settings(void);

// Restarts the node `ms` from now (0.3 s at least, for what was just sent).
void tunnel_node_restart_in(uint32_t ms);
#endif

#if BLUETEETH_PC
// A line for the service's log (the PC node's own, pc_main.c).
void tunnel_node_log_info(const char *text);
#endif

// The connection of the device with index `dev`, if there is one (radio_watch.c).
typedef struct {
    bool     classic;
    uint16_t handle;
    uint16_t interval; // LE: the connection interval, 1.25 ms each
} tunnel_node_link_t;
bool tunnel_node_link(uint8_t dev, tunnel_node_link_t *link);

// Sends one message to the service (pairing.c's §12 messages). A
// BOND_RECORD's bytes are wiped from the node's buffers once it's sent.
void tunnel_node_send_message(uint8_t type, const uint8_t *payload, size_t length);

// Where net_link.c writes a batch of input for tunnel_node_send_message(),
// at once: the buffer every message is made in (INPUT_BATCH_MAX fits).
uint8_t *tunnel_node_batch_buffer(void);

#endif // TUNNEL_NODE_H
