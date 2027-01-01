/*
 * BLE HID host (HID over GATT, BTstack hids_host). Scans continuously,
 * reconnects to bonded devices when they advertise, pairs new ones on
 * request, and logs whether each link was encrypted with stored keys or a
 * new pairing, the evidence M1 needs (plan §7, M1).
 *
 * First come without the service: the node connects as soon as it hears a
 * bonded device. While the service decides (room.h, mode 1) it reports them
 * and connects when told to.
 */

#ifndef HID_LE_H
#define HID_LE_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Sets up the Security Manager handlers and HID client. Call once before the
// radio starts.
void hid_le_init(void);

// Connects to and pairs with a device found by `scan`, forgetting any old
// bond with it first. Returns the Bluetooth status of starting the
// connection (0: connecting).
uint8_t hid_le_pair(uint8_t address_type, const uint8_t address[6]);

// Connects to a bonded device (or a Switch 2 controller) the service chose
// this node for. Returns the Bluetooth status of starting it:
// ERROR_CODE_COMMAND_DISALLOWED while another connection is being made.
uint8_t hid_le_connect_device(uint8_t address_type, const uint8_t address[6], bool switch2);

// How much to scan for devices that wake. The less, the later one is noticed,
// and the more Wi-Fi has the antenna.
typedef enum {
    HID_LE_SCAN_FULL,  // all the time (ESP32: 30 ms of every 100)
    HID_LE_SCAN_LIGHT, // 30 ms of every 100 (ESP32: 20 of every 130)
    HID_LE_SCAN_RARE,  // 20 ms of every second
} hid_le_scan_t;
void hid_le_scan_at(hid_le_scan_t level);

// A search (discovery.h) began or ended: names are asked for during one only,
// where the radio is spared (HID_LE_SPARES_RADIO in hid_le.c).
void hid_le_search_changed(void);

// Stops scanning for a moment, and starts it again. Whether it could: not while it connects or doesn't scan.
bool hid_le_pause_scan(bool pause);

// Whether a connection is being made (one at a time), or one just cancelled hasn't ended yet.
bool hid_le_busy(void);

// Whether `address` is connected, or being connected.
bool hid_le_has_link(const uint8_t address[6]);

// Stops connecting to `address`, if that's what's happening.
void hid_le_cancel_connect(const uint8_t address[6]);

#if BLUETEETH_PC
// The PC node's standing connect (firmware/pc/pc_connect.c, method "wait") waits for these: the bonded LE devices
// with a fixed address (public or static random) that are not connected, when this node may take a device now (not
// connecting already, under the device limit, not one just handed off). Fills at most `max` entries; returns how many.
int hid_le_pc_wanted(uint8_t address_types[], uint8_t addresses[][6], int max);
#endif

// Number of connected LE devices.
int hid_le_connected_count(void);

// Connected LE devices plus a connection being made.
int hid_le_link_count(void);

// Sends an output (2) or feature (3) report to the device with HID client id
// `hids_cid`. `report_id` is -1 for devices without report IDs. `report` must
// stay valid until BTstack has sent it. Returns false if BTstack refused it.
bool hid_le_send_report(uint16_t hids_cid, uint8_t report_type, int report_id,
                        const uint8_t *report, uint8_t length);

// Asks the device with HID client id `hids_cid` for an input (1), output (2)
// or feature (3) report; `report_id` is 0 for devices without report IDs.
// Returns a TUNNEL_REPLY_* code: TUNNEL_REPLY_OK means asked, and the answer
// (the characteristic's value, without the ID) goes to
// tunnel_node_device_got_report.
uint8_t hid_le_get_report(uint16_t hids_cid, uint8_t report_type, uint8_t report_id);

// Whether it looks for adverts now, and for how much of the time (0.625 ms each).
bool hid_le_scanning(uint16_t *interval, uint16_t *window);

#endif // HID_LE_H
