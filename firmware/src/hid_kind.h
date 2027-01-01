/*
 * What kind of device a HID device is (mouse, keyboard, controller or
 * other), from its report descriptor's top-level collections, for "Move
 * devices mid-session" by device type (protocol/tunnel.md §14, key 0x0E;
 * docs/room-choosing.md "By device type"). The service classifies with the
 * same rules (service/core/src/hid_kind.rs); both are tested against
 * protocol/hid-kind-vectors.txt.
 *
 * Rules, first match wins:
 * 0. A top-level collection of page 0xFFBA, usage 0x01, which audio.c makes
 *    up for headphones: audio.
 * 1. IDs from a known source (Device ID or PnP ID) with Nintendo's
 *    (0x057E) or Valve's (0x28DE) USB vendor ID: a controller. Switch 2
 *    controllers are announced with a made-up vendor descriptor, and Steam
 *    Controllers declare keyboard and mouse collections for lizard mode.
 * 2. Any top-level Game Pad (Generic Desktop 0x05) or Joystick (0x04)
 *    collection: a controller.
 * 3. Any top-level Keyboard (0x06) or Keypad (0x07): a keyboard (so a
 *    keyboard with a touchpad is a keyboard).
 * 4. Any top-level Mouse (0x02) or Pointer (0x01): a mouse.
 * 5. Anything else, including a descriptor that can't be read: other.
 *
 * Pure module: no SDK headers, so it is unit tested on the host.
 */

#ifndef HID_KIND_H
#define HID_KIND_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

// A device's kind. UNKNOWN: its descriptor isn't known yet (never moved).
typedef enum {
    HID_KIND_UNKNOWN    = 0,
    HID_KIND_MOUSE      = 1,
    HID_KIND_KEYBOARD   = 2,
    HID_KIND_CONTROLLER = 3,
    HID_KIND_OTHER      = 4,
    HID_KIND_AUDIO      = 5, // plays sound; never moved
} hid_kind_t;

// clang-format off
enum {
    // Key 0x0E's bits (protocol/tunnel.md §14): the kinds that may move.
    HID_KIND_BIT_MOUSE      = 0x01,
    HID_KIND_BIT_KEYBOARD   = 0x02,
    HID_KIND_BIT_CONTROLLER = 0x04,
    HID_KIND_BIT_OTHER      = 0x08,
    HID_KIND_ALL            = 0x0F, // the default: every kind moves

    // A device's own choice (HANDOFF_OVERRIDES, §14).
    HID_KIND_FOLLOW = 0, // its kind's switch
    HID_KIND_ALWAYS = 1, // moves even if its kind's switch is off
    HID_KIND_NEVER  = 2, // never moves
};
// clang-format on

// =============================================================================
// Public API
// =============================================================================

// The kind of a device with this report descriptor and these IDs
// (`id_source` 0 unknown, 1 Bluetooth SIG, 2 USB-IF, as in DEV_CONNECTED).
// Never HID_KIND_UNKNOWN; a descriptor that is empty, cut short or garbage
// is judged on the collections read before the problem (none: other).
hid_kind_t hid_kind_classify(const uint8_t *descriptor, size_t length, uint8_t id_source,
                             uint16_t vendor_id);

// Key 0x0E's bit for `kind`; 0 for HID_KIND_UNKNOWN and HID_KIND_AUDIO.
uint8_t hid_kind_bit(hid_kind_t kind);

// Whether a device of `kind` may be handed off, with key 0x0E = `kinds` and
// the device's own choice `choice` (HID_KIND_FOLLOW/_ALWAYS/_NEVER; another
// value counts as FOLLOW). A device whose kind isn't known yet never is.
// Whether handoff is on at all (key 0x06) is the caller's check.
bool hid_kind_may_move(hid_kind_t kind, uint8_t kinds, uint8_t choice);

// "mouse", "keyboard", "controller", "other", "audio" or "unknown", for logs.
const char *hid_kind_name(hid_kind_t kind);

#endif // HID_KIND_H
