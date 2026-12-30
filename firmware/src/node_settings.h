/*
 * The node's own settings and actions from the Nodes page (protocol/tunnel.md
 * §13): how many devices it holds at once, its status light, and the
 * signal limits and the kinds of device that move for choosing a room
 * (§14), and pairing from the BOOTSEL
 * button and what to do with unknown devices (§17), and finding the service
 * by its beacon (§18). Kept in
 * BTstack's TLV flash store and read on first use, like radio.c: the
 * service's SYNC can be answered before any start-up code has run.
 *
 * Everything runs on the BTstack run loop.
 */

#ifndef NODE_SETTINGS_H
#define NODE_SETTINGS_H

#include <stdbool.h>
#include <stdint.h>

#if BLUETEETH_CONSOLE_USB
#include "console_kinds.h"
#endif
#if BLUETEETH_LIGHT_HW
#include "light_plan.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    // 1–8 (§13). MAX is the node's device table size too (tunnel_node.c,
    // room.c, node_page.c). BTstack is built for one link more (btstack_config.h), so
    // pairing from the window still works with 8 devices connected.
    NODE_SETTINGS_DEFAULT_DEVICES = 8,
    NODE_SETTINGS_MAX_DEVICES     = 8,
    NODE_SETTINGS_MAX_IDENTIFY_S  = 30,

    // Choosing a room (§14, keys 0x04–0x08).
    NODE_SETTINGS_DEFAULT_WEAK_BELOW   = -85, // dBm; 0 = never drop
    NODE_SETTINGS_DEFAULT_REFUSE_S     = 10,
    NODE_SETTINGS_DEFAULT_HANDOFF_BELOW = 0,  // dBm; 0 = off
    NODE_SETTINGS_DEFAULT_HANDOFF_S    = 3,
    NODE_SETTINGS_DEFAULT_COOLDOWN_S   = 30,
    NODE_SETTINGS_MIN_DBM              = -127,
    NODE_SETTINGS_MAX_HANDOFF_S        = 60, // readings kept per device (one a second)
};

// Signal limits for choosing a room. A threshold of 0 turns its check off.
typedef struct {
    int8_t  weak_below;    // Classic: drop a new link averaging below this (dBm)
    uint8_t refuse_s;      // ... and refuse the device for this long
    int8_t  handoff_below; // let go of a device averaging below this (dBm)
    uint8_t handoff_s;     // ... over this many seconds
    uint8_t cooldown_s;    // ... and leave it alone for this long
} node_settings_room_t;

// =============================================================================
// Public API
// =============================================================================

// Most devices at once (1–NODE_SETTINGS_MAX_DEVICES).
uint8_t node_settings_max_devices(void);

// Stores a new limit. False (nothing changed) for 0 or over 8. Existing
// connections are kept.
bool node_settings_set_max_devices(uint8_t count);

// Bluetooth goes off after this many seconds without a server (radio_rest.h;
// 0: never). Setting one out of range is refused (false).
uint16_t node_settings_rest_after(void);
bool     node_settings_set_rest_after(uint16_t seconds);

// The status light: TUNNEL_LIGHT_ON (the default), _QUIET or _OFF.
uint8_t node_settings_light(void);
// False (nothing changed) for another value.
bool node_settings_set_light(uint8_t mode);

// The kinds of device that may be handed off (key 0x0E, HID_KIND_BIT_*;
// default all). False (nothing changed) for a value with other bits set.
uint8_t node_settings_handoff_kinds(void);
bool    node_settings_set_handoff_kinds(uint8_t kinds);

// Whether a short press of the BOOTSEL button starts pairing (the default).
bool node_settings_bootsel_pairing(void);
void node_settings_set_bootsel_pairing(bool on);

// Whether the node listens for the service's beacon when its link is down
// (§18, key 0x0B; the default).
bool node_settings_find_service(void);
void node_settings_set_find_service(bool on);

// Whether the node serves its read-only status page on Wi-Fi (key 0x0C; off by
// default). The Wi-Fi setup page from a BOOTSEL hold works either way.
bool node_settings_status_page(void);
void node_settings_set_status_page(bool on);

// The room the service calls this node (key 0x0D), for its own page: UTF-8,
// NUL-terminated, "" until the service sends one.
const char *node_settings_room_name(void);
// Stores a new name (`length` bytes, at most TUNNEL_MAX_ROOM_NAME, no NUL).
// False (nothing changed) otherwise.
bool node_settings_set_room_name(const char *name, uint8_t length);

// Unknown devices that try to connect: TUNNEL_UNKNOWN_DEVICES_REFUSE (the
// default) or _ASK. Setting another value is refused (false).
uint8_t node_settings_unknown_devices(void);
bool    node_settings_set_unknown_devices(uint8_t mode);

// Bluetooth transmit power (key 0x03), for radios that can set it (the
// ESP32: BLUETEETH_TX_POWER): dBm, one of the radio's steps, -12 to +9 in
// 3 dB steps; +3 until changed (the ESP32's own default).
int8_t node_settings_tx_power(void);
// Stores the step nearest `dbm` (tx_power_step.h) and returns it. The
// radio takes it from radio_tx_power_apply().
int8_t node_settings_set_tx_power(int8_t dbm);

#if BLUETEETH_LIGHT_HW
// The light fitted (key 0x0F; the board's own until set). Stored as given:
// light_begin() checks it against the board.
light_fitted_t node_settings_light_fitted(void);
void           node_settings_set_light_fitted(const light_fitted_t *fitted);
// A fitted light's brightness, % (key 0x10, LIGHT_LEVEL_MIN–MAX, default
// 100). False (nothing changed) out of range.
uint8_t node_settings_light_level(void);
bool    node_settings_set_light_level(uint8_t level);
#endif

#if BLUETEETH_CONSOLE_USB
// What the USB port is for (key 0x12, TUNNEL_USB_PORT_*; a computer until
// set). It counts from the next start (console_node.h).
uint8_t node_settings_usb_port(void);
// False (nothing changed) for another value.
bool node_settings_set_usb_port(uint8_t port);

// What a console's controllers are (key 0x13; four Pro Controllers until
// changed), from the next start.
console_kinds_t node_settings_console_kinds(void);

// Returns whether that's a change.
bool node_settings_set_console_kinds(const console_kinds_t *kinds);
#endif

// Blinks the light fast for `seconds` (1–30), even if it's off.
void node_settings_identify(uint8_t seconds);
bool node_settings_identifying(void);

// The room-choosing limits (read on first use).
const node_settings_room_t *node_settings_room(void);

// Stores one of keys 0x04–0x08 (TUNNEL_SETTING_*). False (nothing changed)
// for another key or a value out of range: dBm -127–0, refuse and cooldown
// 1–255 s, handoff duration 1–60 s.
bool node_settings_set_room(uint8_t key, uint8_t value);

// Whether one more device may connect: connected devices and connections
// being set up are under the limit.
bool node_settings_device_allowed(void);

#endif // NODE_SETTINGS_H
