/*
 * BLE HID host (HID over GATT, BTstack hids_client). Scans continuously,
 * reconnects to bonded devices when they advertise, pairs new ones on
 * request, and logs whether each link was encrypted with stored keys or a
 * new pairing, the evidence M1 needs (plan §7, M1).
 *
 * First-come for now: the node connects as soon as it hears a bonded device.
 * Signal-based arbitration (plan §3.4) replaces that in M7b.
 */

#ifndef HID_LE_H
#define HID_LE_H

#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Sets up the Security Manager handlers and HID client. Call once before the
// radio starts.
void hid_le_init(void);

// Connects to and pairs with a device found by `scan`.
void hid_le_pair(uint8_t address_type, const uint8_t address[6]);

// Number of connected LE devices.
int hid_le_connected_count(void);

#endif // HID_LE_H
