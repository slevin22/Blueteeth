/*
 * The rumble a Nintendo Switch sends a Pro Controller, made simple
 * (docs/research/controllers-nintendo.md §2.7).
 *
 * The console packs one to three steps in the four bytes each actuator gets,
 * and most of them say how much to change, so every packet counts. Here they
 * are followed, and what comes out says how strong each band is now, in the one
 * form that stands on its own: 7 bits each for a band's strength and
 * frequency. That can be repeated, or lost, without harm.
 *
 * Pure module: tested on the host.
 */

#ifndef PRO_RUMBLE_H
#define PRO_RUMBLE_H

#include <stdbool.h>
#include <stdint.h>

enum {
    PRO_RUMBLE_SIZE      = 8, // both actuators, the left one first
    PRO_RUMBLE_ACTUATORS = 2,
};

// One band of one actuator, as powers of two in steps of 1/32.
typedef struct {
    int16_t strength;  // -256 (off) to 0 (full)
    int16_t strongest; // ...since it was last read
    int16_t pitch;     // around the band's own frequency
} pro_rumble_band_t;

typedef struct {
    pro_rumble_band_t low[PRO_RUMBLE_ACTUATORS];
    pro_rumble_band_t high[PRO_RUMBLE_ACTUATORS];
} pro_rumble_t;

// Still, as after a start.
void pro_rumble_init(pro_rumble_t *rumble);

// The rumble bytes of an output report.
void pro_rumble_take(pro_rumble_t *rumble, const uint8_t bytes[PRO_RUMBLE_SIZE]);

// The strongest each band was since the last call, so a short knock isn't
// missed. False if that's nothing.
bool pro_rumble_read(pro_rumble_t *rumble, uint8_t bytes[PRO_RUMBLE_SIZE]);

#endif
