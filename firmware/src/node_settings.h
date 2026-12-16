/*
 * The node's own settings and actions from the Nodes page (protocol/tunnel.md
 * §13): how many devices it holds at once, and its status light. Kept in
 * BTstack's TLV flash store and read on first use, like radio.c: the
 * service's SYNC can be answered before any start-up code has run.
 *
 * Everything runs on the BTstack run loop.
 */

#ifndef NODE_SETTINGS_H
#define NODE_SETTINGS_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    NODE_SETTINGS_DEFAULT_DEVICES = 4,
    // The spec allows 1–7; BTstack here is built for 6 links
    // (MAX_NR_HCI_CONNECTIONS), so a higher value is stored as 6.
    NODE_SETTINGS_SPEC_MAX_DEVICES = 7,
    NODE_SETTINGS_MAX_DEVICES      = 6,
    NODE_SETTINGS_MAX_IDENTIFY_S   = 30,
};

// =============================================================================
// Public API
// =============================================================================

// Most devices at once (1–NODE_SETTINGS_MAX_DEVICES).
uint8_t node_settings_max_devices(void);

// Stores a new limit. False (nothing changed) for 0 or over 7; 7 is stored
// as NODE_SETTINGS_MAX_DEVICES. Existing connections are kept.
bool node_settings_set_max_devices(uint8_t count);

// Whether the status light is on (the default).
bool node_settings_light(void);
void node_settings_set_light(bool on);

// Blinks the light fast for `seconds` (1–30), even if it's off.
void node_settings_identify(uint8_t seconds);
bool node_settings_identifying(void);

// Whether one more device may connect: connected devices and connections
// being set up are under the limit.
bool node_settings_device_allowed(void);

#endif // NODE_SETTINGS_H
