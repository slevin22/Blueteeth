/*
 * Classic Bluetooth HID host (BTstack hid_host): pairs devices on request,
 * accepts reconnections, and logs whether each link was secured with a
 * stored link key or a new pairing, the evidence M1 needs (plan §7, M1).
 */

#ifndef HID_CLASSIC_H
#define HID_CLASSIC_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"

// =============================================================================
// Public API
// =============================================================================

// Sets up the HID host, SSP and page scan. Call once before the radio starts.
void hid_classic_init(void);

// Connects to (and pairs with, if needed) a device in pairing mode. Returns
// the Bluetooth status of starting it (0: connecting).
uint8_t hid_classic_pair(const uint8_t address[6]);

// The same for one that plays sound (audio.h).
uint8_t hid_classic_pair_audio(const uint8_t address[6]);

// From audio.c: its stream is ready, so it can be announced; its stream is
// gone; end its link.
void hid_classic_audio_up(const uint8_t address[6]);
void hid_classic_audio_down(const uint8_t address[6]);
void hid_classic_audio_drop(const uint8_t address[6]);

// Whether a device is paired here (its link key is stored).
bool hid_classic_is_bonded(const uint8_t address[6]);

// Stops what hid_classic_pair() started for `address`, if it hasn't connected
// yet: its old bond then stays as it was.
void hid_classic_cancel_pair(const uint8_t address[6]);

// The owner's answer about an unknown device (§17) that asked to pair and
// waits: allowed, its request is answered as for any device; refused, it's
// turned down and disconnected. Nothing if `address` isn't one.
void hid_classic_unknown_answer(const uint8_t address[6], bool allow);

// The new link `handle` passed room.c's weak-link check: announce the
// device once everything else about it is in.
void hid_classic_signal_ok(hci_con_handle_t handle);

// Number of open HID connections.
int hid_classic_connected_count(void);

// Number of Classic links, including ones still being set up.
int hid_classic_link_count(void);

// Sends an output (2) or feature (3) report to device `cid`. `report_id` is
// -1 for devices without report IDs. `report` must stay valid until BTstack
// has sent it. Returns false if BTstack refused it (busy or too long).
bool hid_classic_send_report(uint16_t cid, uint8_t report_type, int report_id,
                             const uint8_t *report, uint8_t length);

// Asks device `cid` for an input (1), output (2) or feature (3) report;
// `report_id` is -1 for devices without report IDs. Returns a TUNNEL_REPLY_*
// code: TUNNEL_REPLY_OK means asked, and the answer goes to
// tunnel_node_device_got_report.
uint8_t hid_classic_get_report(uint16_t cid, uint8_t report_type, int report_id);

#endif // HID_CLASSIC_H
