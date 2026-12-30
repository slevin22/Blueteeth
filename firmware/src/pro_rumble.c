/*
 * A Nintendo Switch's rumble. See pro_rumble.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pro_rumble.h"

#include <stddef.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    STRENGTH_OFF = -256,
    PITCH_REACH  = 64,
    PITCH_CENTRE = 64, // the code of a band's own frequency

    // The packing, in the top two bits.
    PACKING_NONE  = 0,
    PACKING_ONE   = 1, // or three, with a value
    PACKING_TWO   = 2,
    PACKING_THREE = 3,

    // Steps (5 bits). Those from STEP_CHANGE on change both a little.
    STEP_RESET    = 0,
    STEP_FULL     = 1,  // to 11: half a power weaker each
    STEP_PITCH    = 12, // to 16
    STEP_CHANGE   = 17,
    STEP_KEEP     = 24,
    STEP_MASK     = 0x1F,
    STEP_WEAKER   = 16,
    STEP_PITCH_BY = 6,
};

// =============================================================================
// Helpers
// =============================================================================

static int16_t rumble_within(int value, int least, int most)
{
    return (int16_t)(value < least ? least : value > most ? most : value);
}

static void rumble_set_strength(pro_rumble_band_t *band, int strength)
{
    band->strength = rumble_within(strength, STRENGTH_OFF, 0);
    if (band->strength > band->strongest) {
        band->strongest = band->strength;
    }
}

static void rumble_set_pitch(pro_rumble_band_t *band, int pitch)
{
    band->pitch = rumble_within(pitch, -PITCH_REACH, PITCH_REACH);
}

static void rumble_step(pro_rumble_band_t *band, uint32_t step)
{
    // Strength, then pitch: 17 to 31 are every pair of these.
    static const int8_t STRONGER[] = {4, 4, 4, 1, 1, 1, 0, 0, 0, -1, -1, -1, -4, -4, -4};
    step &= STEP_MASK;
    if (step == STEP_RESET) {
        rumble_set_strength(band, STRENGTH_OFF);
        rumble_set_pitch(band, 0);
    } else if (step < STEP_PITCH) {
        rumble_set_strength(band, -STEP_WEAKER * (int)(step - STEP_FULL));
    } else if (step < STEP_CHANGE) {
        rumble_set_pitch(band, STEP_PITCH_BY * ((int)step - STEP_PITCH - 2));
    } else if (step != STEP_KEEP) {
        uint32_t change = step - STEP_CHANGE;
        rumble_set_strength(band, band->strength + STRONGER[change]);
        rumble_set_pitch(band, band->pitch + 1 - (int)(change % 3));
    }
}

// A band's strength from its 7-bit code, and back: finer the stronger.
static int rumble_strength(uint32_t code)
{
    code &= 0x7F;
    if (code == 0) {
        return STRENGTH_OFF;
    }
    if (code < 16) {
        return 8 * (int)code - 248;
    }
    return code < 32 ? 2 * (int)code - 158 : (int)code - 127;
}

static uint32_t rumble_strength_code(int strength)
{
    if (strength >= -95) {
        return (uint32_t)(strength + 127);
    }
    if (strength >= -126) {
        return (uint32_t)(strength + 158) / 2;
    }
    return strength >= -240 ? (uint32_t)(strength + 248) / 8 : 0;
}

static int rumble_pitch(uint32_t code)
{
    return (int)(code & 0x7F) - PITCH_CENTRE;
}

static void rumble_take_one(pro_rumble_band_t *low, pro_rumble_band_t *high, uint32_t word)
{
    if ((word & 0xFFFFF) == 0) {
        rumble_step(high, word >> 20);
        rumble_step(low, word >> 25);
    } else if ((word & 3) == 0) {
        rumble_set_pitch(high, rumble_pitch(word >> 2));
        rumble_set_strength(high, rumble_strength(word >> 9));
        rumble_set_pitch(low, rumble_pitch(word >> 16));
        rumble_set_strength(low, rumble_strength(word >> 23));
    } else {
        pro_rumble_band_t *band = (word & 1) != 0 ? high : low;
        if ((word & 4) != 0) {
            rumble_set_pitch(band, rumble_pitch(word >> 23));
        } else {
            rumble_set_strength(band, rumble_strength(word >> 23));
        }
        rumble_step(high, word >> 13);
        rumble_step(low, word >> 18);
        rumble_step(high, word >> 3);
        rumble_step(low, word >> 8);
    }
}

static void rumble_take_two(pro_rumble_band_t *low, pro_rumble_band_t *high, uint32_t word)
{
    if ((word & 0x3FF) == 0) {
        rumble_step(high, word >> 20);
        rumble_step(low, word >> 25);
        rumble_step(high, word >> 10);
        rumble_step(low, word >> 15);
        return;
    }
    bool               to_high = (word & 1) != 0;
    pro_rumble_band_t *band    = to_high ? high : low;
    rumble_set_pitch(band, rumble_pitch(word >> 1));
    rumble_set_strength(band, rumble_strength(word >> 23));
    rumble_step(to_high ? low : high, word >> 18);
    rumble_step(high, word >> 8);
    rumble_step(low, word >> 13);
}

static uint32_t rumble_read_band(pro_rumble_band_t *band)
{
    uint32_t code   = rumble_strength_code(band->strongest);
    band->strongest = band->strength;
    // Off is always written the same way.
    uint32_t pitch =
        code == 0 ? PITCH_CENTRE : (uint32_t)rumble_within(band->pitch + PITCH_CENTRE, 0, 0x7F);
    return pitch | code << 7;
}

// =============================================================================
// Public API
// =============================================================================

void pro_rumble_init(pro_rumble_t *rumble)
{
    static const pro_rumble_band_t OFF = {.strength = STRENGTH_OFF, .strongest = STRENGTH_OFF};
    for (size_t i = 0; i < PRO_RUMBLE_ACTUATORS; i++) {
        rumble->low[i]  = OFF;
        rumble->high[i] = OFF;
    }
}

void pro_rumble_take(pro_rumble_t *rumble, const uint8_t bytes[PRO_RUMBLE_SIZE])
{
    for (size_t i = 0; i < PRO_RUMBLE_ACTUATORS; i++) {
        pro_rumble_band_t *low  = &rumble->low[i];
        pro_rumble_band_t *high = &rumble->high[i];
        uint32_t           word = le_rd32(&bytes[4 * i]);
        switch (word >> 30) {
        case PACKING_ONE:
            rumble_take_one(low, high, word);
            break;
        case PACKING_TWO:
            rumble_take_two(low, high, word);
            break;
        case PACKING_THREE:
            for (int at = 20; at >= 0; at -= 10) {
                rumble_step(high, word >> at);
                rumble_step(low, word >> (at + 5));
            }
            break;
        case PACKING_NONE:
        default:
            break; // nothing new
        }
    }
}

bool pro_rumble_read(pro_rumble_t *rumble, uint8_t bytes[PRO_RUMBLE_SIZE])
{
    bool any = false;
    for (size_t i = 0; i < PRO_RUMBLE_ACTUATORS; i++) {
        uint32_t high = rumble_read_band(&rumble->high[i]);
        uint32_t low  = rumble_read_band(&rumble->low[i]);
        any           = any || ((high | low) >> 7) != 0;
        le_wr32(&bytes[4 * i], high << 2 | low << 16 | 1u << 30);
    }
    return any;
}
