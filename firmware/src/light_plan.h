/*
 * The status light a node has fitted, and what it shows (protocol/tunnel.md
 * §13 keys 0x0F and 0x10). Pure: no SDK, so the host tests run it.
 *
 * Fitted lights:
 *   board    the board's own LED (the Pico W's, on the radio chip): on/off
 *            only, driven by m1_main.c's blinks as before;
 *   pin      one LED on a GPIO, dimmable (PWM);
 *   rgb_pins red, green and blue LEDs (or one RGB LED) on three GPIOs (PWM);
 *   ws2812   a WS2812/SK6812 RGB LED on one GPIO (PIO).
 *
 * What a fitted light shows. Its colour is the node's mode: blue for a
 * computer's, purple for a console's (console_node.h); its movement is the
 * state. Standing by, a slow pulse; pairing and the Wi-Fi setup network,
 * flashing; connected, steady; Quiet, a short blip every 4 s. A console's node
 * shows its server instead: climbing from out to bright every 2 s while joining
 * Wi-Fi, faster while looking for its server, then steady; a faint glow with a
 * short flash every 2 s while the console isn't using it. Not modes: Identify
 * flashes white, Bluetooth off is three amber flashes every 2 s. A dimmable
 * light of one colour shows the same without the colours; one that only
 * switches, the board's, flashes instead (light_show_t).
 */
#ifndef LIGHT_PLAN_H
#define LIGHT_PLAN_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    LIGHT_KIND_BOARD    = 0,
    LIGHT_KIND_PIN      = 1,
    LIGHT_KIND_RGB_PINS = 2,
    LIGHT_KIND_WS2812   = 3,

    LIGHT_FLAG_INVERTED  = 0x01, // pin, rgb_pins: lit when low (common anode)
    LIGHT_FLAG_RGB_ORDER = 0x02, // ws2812: red, green, blue (else green, red, blue)
    LIGHT_FLAGS_KNOWN    = 0x03,

    LIGHT_NO_PIN     = 0xFF, // an unused pin entry
    LIGHT_FITTED_LEN = 5,    // kind, three pins, flags (key 0x0F)

    LIGHT_LEVEL_MIN     = 5, // brightness, % (key 0x10)
    LIGHT_LEVEL_MAX     = 100,
    LIGHT_LEVEL_DEFAULT = 100,

    LIGHT_CONFIRM_MS = 4500,

    LIGHT_FRAME_MS = 20, // a pulse is drawn this often
};

// What the node is doing, for the light (m1_main.c works it out).
typedef enum {
    LIGHT_SHOW_OFF,       // the light is switched off
    LIGHT_SHOW_IDENTIFY,  // Identify from the Nodes page
    LIGHT_SHOW_PAIRING,   // pairing, looking for devices, or the setup network
    LIGHT_SHOW_BT_OFF,    // Bluetooth switched off
    LIGHT_SHOW_CONNECTED, // a device connected
    LIGHT_SHOW_STANDBY,   // nothing connected
    // A console's node (console_node.h), in place of the last three.
    // Flashes, on a light that only switches: one, two, or solid but out briefly
    // every 2 s.
    LIGHT_SHOW_JOINING,    // no Wi-Fi yet
    LIGHT_SHOW_SEARCHING,  // on Wi-Fi, no server yet
    LIGHT_SHOW_NO_CONSOLE, // a server, but the console isn't using it
    // The button switched the USB port (bootsel.h), `now_ms` from then on, for
    // LIGHT_CONFIRM_MS.
    LIGHT_SHOW_TO_COMPUTER, // two long flashes
    LIGHT_SHOW_TO_CONSOLE,  // five quick ones
} light_show_t;

typedef struct {
    uint8_t kind;    // LIGHT_KIND_*
    uint8_t pins[3]; // GPIOs: pin: [0]; rgb_pins: red, green, blue; ws2812: [0]; unused LIGHT_NO_PIN
    uint8_t flags;   // LIGHT_FLAG_*
} light_fitted_t;

typedef struct {
    uint8_t red, green, blue;
} light_rgb_t;

// What the light can do.
typedef enum {
    LIGHT_CAN_SWITCH, // on and off: the board's
    LIGHT_CAN_DIM,    // one colour, any brightness
    LIGHT_CAN_COLOUR, // any colour
} light_can_t;

// How to show it.
typedef struct {
    light_can_t can;
    uint8_t     level;   // brightness, % (LIGHT_LEVEL_MIN to LIGHT_LEVEL_MAX)
    bool        quiet;   // the light setting Quiet
    bool        console; // the node's mode: a console's, else a computer's
} light_look_t;

// =============================================================================
// Public API
// =============================================================================

// The board's own LED: nothing fitted.
light_fitted_t light_fitted_board(void);

// Whether `fitted` can be used: a known kind; the pins it needs, distinct, each
// set in `usable` (bit n: GPIO n), the rest LIGHT_NO_PIN; only flags that kind
// has. (That rgb_pins' three are on different PWM outputs depends on the
// chip: light.c checks it.)
bool light_fitted_valid(const light_fitted_t *fitted, uint64_t usable);

// Key 0x0F's value to and from a light_fitted_t (LIGHT_FITTED_LEN bytes).
// Parsing checks only the length.
bool light_fitted_from_bytes(const uint8_t *bytes, uint8_t length, light_fitted_t *out);
void light_fitted_to_bytes(const light_fitted_t *fitted, uint8_t out[LIGHT_FITTED_LEN]);

// Whether `level` is a brightness key 0x10 takes.
bool light_level_valid(uint8_t level);

// The colour to show at `now_ms` for `show`, and in *next_ms how soon it may
// change (while it fades: LIGHT_FRAME_MS). A light of one colour: all three the
// same.
light_rgb_t light_frame(light_show_t show, light_look_t look, uint32_t now_ms, uint32_t *next_ms);

#endif // LIGHT_PLAN_H
