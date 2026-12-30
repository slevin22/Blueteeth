/*
 * The fitted status light's description and patterns (light_plan.h).
 */
#include "light_plan.h"

#include <stddef.h>

// =============================================================================
// Constants
// =============================================================================

// Timings as the ATOM U (firmware/esp32/main/status_led.c), and the triple
// flash of m1_main.c for Bluetooth off.
enum {
    PLAN_PULSE_MS        = 3000, // standing by: one breath
    PLAN_FLASH_MS        = 150,  // pairing: on, then off, this long each
    PLAN_IDENTIFY_MS     = 100,
    PLAN_QUIET_ON_MS     = 80,   // Quiet: one blip...
    PLAN_QUIET_EVERY_MS  = 4000, // ...this often
    PLAN_TRIPLE_ON_MS    = 150,
    PLAN_TRIPLE_GAP_MS   = 150,
    PLAN_TRIPLE_EVERY_MS = 2000,
    PLAN_WINK_MS         = 150, // solid, but out this long every PLAN_TRIPLE_EVERY_MS
    // Out before the flashes and after them, so they stand apart from what the
    // light shows otherwise. All of it takes LIGHT_CONFIRM_MS.
    PLAN_CONFIRM_DARK_MS     = 1000,
    PLAN_CONFIRM_SLOW_MS     = 1000,
    PLAN_CONFIRM_SLOW_GAP_MS = 500,
    PLAN_CONFIRM_FAST_MS     = 200,
    PLAN_CONFIRM_FAST_GAP_MS = 300,
    // A dimmable light on a console's node that is starting: it climbs from out
    // to bright, again and again, faster once it's on Wi-Fi.
    PLAN_CLIMB_SLOW_MS = 2000,
    PLAN_CLIMB_FAST_MS = 600,
    PLAN_CHECK_MS      = 100, // a steady light looks at the state again this often

    // Brightness of 255 at 100 %: the ATOM U's (pulse doubled at the owner's
    // ask), which are already bright on a bare LED.
    PLAN_PULSE_LOW    = 2,
    PLAN_PULSE_HIGH   = 28,
    PLAN_FLASH_LEVEL  = 48,
    PLAN_STEADY_LEVEL = 24, // connected
    PLAN_GLOW_LEVEL   = 4,  // a server, but no console
    PLAN_QUIET_LEVEL  = 12,
    PLAN_AMBER_LEVEL  = 40,
};

// =============================================================================
// Helpers
// =============================================================================

static uint8_t plan_scale(uint32_t value, uint8_t level)
{
    uint32_t scaled = value * level / LIGHT_LEVEL_MAX;
    if (value > 0 && scaled == 0) {
        scaled = 1; // dimmed, never out
    }
    return scaled > 255 ? 255 : (uint8_t)scaled;
}

static uint32_t plan_until(uint32_t now_ms, uint32_t every_ms)
{
    return every_ms - now_ms % every_ms;
}

// A confirmation of `flashes` flashes: whether the light is on `at` ms into
// it, and how long that lasts.
static bool plan_confirm(uint32_t at, uint32_t flashes, uint32_t on_ms, uint32_t off_ms,
                         uint32_t *next)
{
    if (at < PLAN_CONFIRM_DARK_MS) {
        *next = PLAN_CONFIRM_DARK_MS - at;
        return false;
    }
    at -= PLAN_CONFIRM_DARK_MS;
    if (at >= flashes * (on_ms + off_ms)) {
        *next = PLAN_CHECK_MS; // out until it ends
        return false;
    }
    at %= on_ms + off_ms;
    bool on = at < on_ms;
    *next   = on ? on_ms - at : on_ms + off_ms - at;
    return on;
}

// `count` flashes, then dark until the next round (Quiet: shorter, fainter and
// less often): the brightness at `now_ms`, and how long it lasts.
static uint32_t plan_flashes(uint32_t now_ms, uint32_t count, bool quiet, uint32_t *next)
{
    uint32_t on      = quiet ? PLAN_QUIET_ON_MS : PLAN_TRIPLE_ON_MS;
    uint32_t step    = on + PLAN_TRIPLE_GAP_MS;
    uint32_t every   = quiet ? PLAN_QUIET_EVERY_MS : PLAN_TRIPLE_EVERY_MS;
    uint32_t at      = now_ms % every;
    uint32_t in_step = at % step;
    if (at >= count * step) {
        *next = every - at;
        return 0;
    }
    if (in_step >= on) {
        *next = step - in_step;
        return 0;
    }
    *next = on - in_step;
    return quiet ? PLAN_QUIET_LEVEL * 2 : PLAN_AMBER_LEVEL;
}

// A breath of `every_ms` between two brightnesses: a triangle wave, squared so
// the dim end lingers.
static uint32_t plan_breath(uint32_t now_ms, uint32_t every_ms, uint32_t low, uint32_t high)
{
    uint32_t phase = now_ms % every_ms;
    uint32_t half  = every_ms / 2;
    uint32_t up    = phase < half ? phase : every_ms - phase;
    return low + (high - low) * up * up / (half * half);
}

static uint32_t plan_min(uint32_t a, uint32_t b)
{
    return a < b ? a : b;
}

// =============================================================================
// Public API
// =============================================================================

light_fitted_t light_fitted_board(void)
{
    light_fitted_t board = {LIGHT_KIND_BOARD, {LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_NO_PIN}, 0};
    return board;
}

bool light_fitted_valid(const light_fitted_t *fitted, uint64_t usable)
{
    size_t  needed;
    uint8_t flags;
    switch (fitted->kind) {
    case LIGHT_KIND_BOARD:
        needed = 0;
        flags  = 0;
        break;
    case LIGHT_KIND_PIN:
        needed = 1;
        flags  = LIGHT_FLAG_INVERTED;
        break;
    case LIGHT_KIND_RGB_PINS:
        needed = 3;
        flags  = LIGHT_FLAG_INVERTED;
        break;
    case LIGHT_KIND_WS2812:
        needed = 1;
        flags  = LIGHT_FLAG_RGB_ORDER;
        break;
    default:
        return false;
    }
    if ((fitted->flags & (uint8_t)~flags) != 0) {
        return false;
    }
    for (size_t i = 0; i < 3; i++) {
        uint8_t pin = fitted->pins[i];
        if (i >= needed) {
            if (pin != LIGHT_NO_PIN) {
                return false;
            }
            continue;
        }
        if (pin >= 64 || (usable & ((uint64_t)1 << pin)) == 0) {
            return false;
        }
        for (size_t j = 0; j < i; j++) {
            if (fitted->pins[j] == pin) {
                return false;
            }
        }
    }
    return true;
}

bool light_fitted_from_bytes(const uint8_t *bytes, uint8_t length, light_fitted_t *out)
{
    if (length != LIGHT_FITTED_LEN) {
        return false;
    }
    out->kind    = bytes[0];
    out->pins[0] = bytes[1];
    out->pins[1] = bytes[2];
    out->pins[2] = bytes[3];
    out->flags   = bytes[4];
    return true;
}

void light_fitted_to_bytes(const light_fitted_t *fitted, uint8_t out[LIGHT_FITTED_LEN])
{
    out[0] = fitted->kind;
    out[1] = fitted->pins[0];
    out[2] = fitted->pins[1];
    out[3] = fitted->pins[2];
    out[4] = fitted->flags;
}

bool light_level_valid(uint8_t level)
{
    return level >= LIGHT_LEVEL_MIN && level <= LIGHT_LEVEL_MAX;
}

light_rgb_t light_frame(light_show_t show, light_look_t look, uint32_t now_ms, uint32_t *next_ms)
{
    // Most of it is one brightness, in the mode's colour. `fades`: the light
    // can be dimmed, so a state moves instead of only flashing.
    uint32_t value   = 0;
    uint32_t next    = PLAN_CHECK_MS;
    bool     fades   = look.can != LIGHT_CAN_SWITCH;
    bool     quiet   = look.quiet;
    bool     console = look.console;
    switch (show) {
    case LIGHT_SHOW_OFF:
        break;
    case LIGHT_SHOW_IDENTIFY:
        value = (now_ms / PLAN_IDENTIFY_MS) % 2 == 0 ? PLAN_FLASH_LEVEL : 0;
        next  = plan_until(now_ms, PLAN_IDENTIFY_MS);
        break;
    case LIGHT_SHOW_PAIRING:
        value = (now_ms / PLAN_FLASH_MS) % 2 == 0 ? PLAN_FLASH_LEVEL : 0;
        next  = plan_until(now_ms, PLAN_FLASH_MS);
        break;
    case LIGHT_SHOW_JOINING:
    case LIGHT_SHOW_SEARCHING:
        if (fades && !quiet) {
            uint32_t every = show == LIGHT_SHOW_JOINING ? PLAN_CLIMB_SLOW_MS : PLAN_CLIMB_FAST_MS;
            uint32_t at    = now_ms % every;
            value          = PLAN_FLASH_LEVEL * at * at / (every * every);
            next           = LIGHT_FRAME_MS;
            break;
        }
        value = plan_flashes(now_ms, show == LIGHT_SHOW_JOINING ? 1 : 2, quiet, &next);
        break;
    case LIGHT_SHOW_BT_OFF:
        value = plan_flashes(now_ms, 3, quiet, &next);
        break;
    case LIGHT_SHOW_CONNECTED:
        value = PLAN_STEADY_LEVEL; // solid, in Quiet too
        break;
    case LIGHT_SHOW_NO_CONSOLE: {
        uint32_t at    = now_ms % PLAN_TRIPLE_EVERY_MS;
        bool     blink = at < PLAN_WINK_MS;
        if (fades) {
            value = blink && !quiet ? PLAN_FLASH_LEVEL : PLAN_GLOW_LEVEL;
        } else {
            value = blink ? 0 : PLAN_STEADY_LEVEL;
        }
        next = blink ? PLAN_WINK_MS - at : PLAN_TRIPLE_EVERY_MS - at;
        break;
    }
    case LIGHT_SHOW_TO_COMPUTER: {
        console = false;
        bool on = plan_confirm(now_ms, 2, PLAN_CONFIRM_SLOW_MS, PLAN_CONFIRM_SLOW_GAP_MS, &next);
        value   = on ? PLAN_FLASH_LEVEL : 0;
        if (on && fades) { // up and down again
            value = plan_breath(PLAN_CONFIRM_SLOW_MS - next, PLAN_CONFIRM_SLOW_MS, 1, value);
            next  = LIGHT_FRAME_MS;
        }
        break;
    }
    case LIGHT_SHOW_TO_CONSOLE:
        console = true;
        if (plan_confirm(now_ms, 5, PLAN_CONFIRM_FAST_MS, PLAN_CONFIRM_FAST_GAP_MS, &next)) {
            value = PLAN_FLASH_LEVEL;
        }
        break;
    case LIGHT_SHOW_STANDBY:
        if (quiet) {
            uint32_t at = now_ms % PLAN_QUIET_EVERY_MS;
            value       = at < PLAN_QUIET_ON_MS ? PLAN_QUIET_LEVEL : 0;
            next        = (value > 0 ? PLAN_QUIET_ON_MS : PLAN_QUIET_EVERY_MS) - at;
        } else {
            value = plan_breath(now_ms, PLAN_PULSE_MS, PLAN_PULSE_LOW, PLAN_PULSE_HIGH);
            next  = LIGHT_FRAME_MS;
        }
        break;
    }
    uint32_t red = value, green = value, blue = value; // one colour, or Identify's white
    if (look.can == LIGHT_CAN_COLOUR && show == LIGHT_SHOW_BT_OFF) {
        green = value / 3; // amber
        blue  = 0;
    } else if (look.can == LIGHT_CAN_COLOUR && show != LIGHT_SHOW_IDENTIFY) {
        red   = console ? (value * 2 + 2) / 3 : 0; // purple, else blue
        green = 0;
    }
    light_rgb_t out = {plan_scale(red, look.level), plan_scale(green, look.level),
                       plan_scale(blue, look.level)};
    *next_ms        = plan_min(next == 0 ? 1 : next, PLAN_CHECK_MS);
    return out;
}
