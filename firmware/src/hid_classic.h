/*
 * Classic Bluetooth HID host (BTstack hid_host): pairs devices on request,
 * accepts reconnections, and logs whether each link was secured with a
 * stored link key or a new pairing, the evidence M1 needs (plan §7, M1).
 */

#ifndef HID_CLASSIC_H
#define HID_CLASSIC_H

#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Sets up the HID host, SSP and page scan. Call once before the radio starts.
void hid_classic_init(void);

// Connects to (and pairs with, if needed) a device in pairing mode.
void hid_classic_pair(const uint8_t address[6]);

// Number of open HID connections.
int hid_classic_connected_count(void);

#endif // HID_CLASSIC_H
