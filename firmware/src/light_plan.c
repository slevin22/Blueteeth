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
    PLAN_WINK_MS         = 150,  // solid, but out this long every PLAN_TRIPLE_EVERY_MS
    PLAN_CONFIRM_MS      = 1000, // one of three rounds: one long flash, or two quick ones
    PLAN_CONFIRM_LONG_MS = 700,
    PLAN_CONFIRM_FAST_MS = 120, // on, off, on
    PLAN_CHECK_MS        = 100, // a steady light looks at the state again this often

    // Brightness of 255 at 100 %: the ATOM U's (pulse doubled at the owner's
    // ask), which are already bright on a bare LED.
    PLAN_PULSE_LOW   = 2,
    PLAN_PULSE_HIGH  = 28,
    PLAN_FLASH_LEVEL = 48,
    PLAN_GREEN_LEVEL = 20,
    PLAN_QUIET_LEVEL = 12,
    PLAN_AMBER_LEVEL = 40,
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

light_rgb_t light_frame(light_show_t show, bool quiet, uint32_t now_ms, uint8_t level, bool colour,
                        uint32_t *next_ms)
{
    light_rgb_t out  = {0, 0, 0};
    uint32_t    red = 0, green = 0, blue = 0;
    uint32_t    next = PLAN_CHECK_MS;
    switch (show) {
    case LIGHT_SHOW_OFF:
        break;
    case LIGHT_SHOW_IDENTIFY:
        if ((now_ms / PLAN_IDENTIFY_MS) % 2 == 0) {
            red = green = blue = PLAN_FLASH_LEVEL;
        }
        next = plan_until(now_ms, PLAN_IDENTIFY_MS);
        break;
    case LIGHT_SHOW_PAIRING:
        if ((now_ms / PLAN_FLASH_MS) % 2 == 0) {
            blue = PLAN_FLASH_LEVEL;
        }
        next = plan_until(now_ms, PLAN_FLASH_MS);
        break;
    case LIGHT_SHOW_BT_OFF:
    case LIGHT_SHOW_JOINING:
    case LIGHT_SHOW_SEARCHING: {
        uint32_t flashes = show == LIGHT_SHOW_JOINING ? 1 : show == LIGHT_SHOW_SEARCHING ? 2 : 3;
        uint32_t on    = quiet ? PLAN_QUIET_ON_MS : PLAN_TRIPLE_ON_MS;
        uint32_t step  = on + PLAN_TRIPLE_GAP_MS;
        uint32_t every = quiet ? PLAN_QUIET_EVERY_MS : PLAN_TRIPLE_EVERY_MS;
        uint32_t at    = now_ms % every;
        if (at < flashes * step) {
            uint32_t in_step = at % step;
            if (in_step < on) {
                red   = quiet ? PLAN_QUIET_LEVEL * 2 : PLAN_AMBER_LEVEL;
                green = red / 3;
                next  = on - in_step;
            } else {
                next = step - in_step;
            }
        } else {
            next = every - at;
        }
        break;
    }
    case LIGHT_SHOW_CONNECTED:
        green = PLAN_GREEN_LEVEL; // solid, in Quiet too
        break;
    case LIGHT_SHOW_NO_CONSOLE: {
        uint32_t at = now_ms % PLAN_TRIPLE_EVERY_MS;
        if (at < PLAN_WINK_MS) {
            next = PLAN_WINK_MS - at;
        } else {
            green = PLAN_GREEN_LEVEL;
            next  = PLAN_TRIPLE_EVERY_MS - at;
        }
        break;
    }
    case LIGHT_SHOW_TO_COMPUTER: {
        uint32_t at = now_ms % PLAN_CONFIRM_MS;
        if (at < PLAN_CONFIRM_LONG_MS) {
            red = green = blue = PLAN_FLASH_LEVEL;
            next               = PLAN_CONFIRM_LONG_MS - at;
        } else {
            next = PLAN_CONFIRM_MS - at;
        }
        break;
    }
    case LIGHT_SHOW_TO_CONSOLE: {
        uint32_t at = now_ms % PLAN_CONFIRM_MS;
        if (at < 3 * PLAN_CONFIRM_FAST_MS) {
            green = (at / PLAN_CONFIRM_FAST_MS) % 2 == 0 ? PLAN_FLASH_LEVEL : 0;
            next  = plan_until(at, PLAN_CONFIRM_FAST_MS);
        } else {
            next = PLAN_CONFIRM_MS - at;
        }
        break;
    }
    case LIGHT_SHOW_STANDBY:
        if (quiet) {
            uint32_t at = now_ms % PLAN_QUIET_EVERY_MS;
            if (at < PLAN_QUIET_ON_MS) {
                blue = PLAN_QUIET_LEVEL;
                next = PLAN_QUIET_ON_MS - at;
            } else {
                next = PLAN_QUIET_EVERY_MS - at;
            }
        } else {
            // Triangle wave, squared so the dim end lingers like a breath.
            uint32_t phase = now_ms % PLAN_PULSE_MS;
            uint32_t half  = PLAN_PULSE_MS / 2;
            uint32_t up    = phase < half ? phase : PLAN_PULSE_MS - phase;
            blue = PLAN_PULSE_LOW + (PLAN_PULSE_HIGH - PLAN_PULSE_LOW) * up * up / (half * half);
            next = LIGHT_FRAME_MS;
        }
        break;
    }
    if (!colour) {
        // One colour: as bright as the brightest of the three.
        uint32_t one = red > green ? red : green;
        one          = one > blue ? one : blue;
        red = green = blue = one;
    }
    out.red   = plan_scale(red, level);
    out.green = plan_scale(green, level);
    out.blue  = plan_scale(blue, level);
    *next_ms  = plan_min(next == 0 ? 1 : next, PLAN_CHECK_MS);
    return out;
}
