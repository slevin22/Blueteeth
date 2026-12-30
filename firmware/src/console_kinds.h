/*
 * What the controllers a console's node shows are: the kinds a console can
 * be offered, how many, and each kind's reports (docs/console-usb-plan.md
 * §4.1). The Pro Controller's own protocol is pro_pad.h; it's only named here.
 *
 * Layouts are the ones the GP2040-CE and OGX-Mini projects use (MIT), and
 * those of Linux' hid-sony, xpad and wii-u-gc-adapter.
 *
 * Pure module: tested on the host.
 */

#ifndef CONSOLE_KINDS_H
#define CONSOLE_KINDS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pro_pad.h"

// =============================================================================
// Constants
// =============================================================================

// Setting 0x13's first byte (protocol/tunnel.md §13).
enum {
    CONSOLE_KIND_PRO        = 0, // wired Pro Controller
    CONSOLE_KIND_XBOX360    = 1, // wired Xbox 360 controller, for computers
    CONSOLE_KIND_DUALSHOCK3 = 2,
    CONSOLE_KIND_GAMECUBE   = 3, // the Wii U's GameCube adapter: four in one
    CONSOLE_KIND_XBOX       = 4, // the original Xbox's controller
    CONSOLE_KIND_PS_CLASSIC = 5,
    CONSOLE_KINDS           = 6,
};

enum {
    CONSOLE_KINDS_PADS        = 4,
    CONSOLE_KINDS_VALUE_SIZE  = 2 + 3 * CONSOLE_KINDS_PADS, // setting 0x13
    CONSOLE_KINDS_REPORT_SIZE = 64,                         // no report is larger
};

// =============================================================================
// Types
// =============================================================================

// Setting 0x13.
typedef struct {
    uint8_t kind;
    uint8_t count;
    uint8_t colours[CONSOLE_KINDS_PADS][3]; // Pro Controller grips: red, green, blue
} console_kinds_t;

// What a host asks of one controller.
typedef struct {
    uint8_t strong; // the motors, 0 to 255
    uint8_t weak;
    uint8_t player; // whose lights it sets, 1 to 4; 0: nobody's
} console_wants_t;

// =============================================================================
// Public API
// =============================================================================

// Four Pro Controllers in four colours: a node nobody has told otherwise.
extern const console_kinds_t CONSOLE_KINDS_DEFAULT;

// The most controllers of a kind one node can be; 0 for an unknown kind.
uint8_t console_kinds_most(uint8_t kind);

// Setting 0x13 to and from its bytes. False for a value that isn't valid.
bool console_kinds_read(const uint8_t *value, size_t length, console_kinds_t *kinds);
void console_kinds_write(const console_kinds_t *kinds, uint8_t value[CONSOLE_KINDS_VALUE_SIZE]);

// How many USB interfaces (each with its reports) `kinds` has: one per
// controller, but the GameCube adapter is one for all.
uint8_t console_kinds_interfaces(const console_kinds_t *kinds);

// The input report of USB interface `index`, for every kind but the Pro
// Controller. `states` are what all four players hold, `used` who there is
// (bit 0 the first). Returns its length, its report ID included.
size_t console_kinds_report(uint8_t kind, uint8_t index,
                            const pro_pad_state_t states[CONSOLE_KINDS_PADS], uint8_t used,
                            uint8_t report[CONSOLE_KINDS_REPORT_SIZE]);

// A report from the host for USB interface `index`, for every kind but the
// Pro Controller: changes `wants` as it says. `control`: it came by a control
// request, where a DualShock 3's has no report ID. Anything else is ignored.
void console_kinds_output(uint8_t kind, uint8_t index, const uint8_t *report, size_t length,
                          bool control, console_wants_t wants[CONSOLE_KINDS_PADS]);

#endif
