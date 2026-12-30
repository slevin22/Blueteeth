/*
 * The node's status light on the Pico boards: the board's own LED (on the
 * radio chip), or a light fitted to GPIOs (light_plan.h), as the Nodes page
 * describes it (protocol/tunnel.md §13 keys 0x0F, 0x10). Runs on the BTstack
 * run loop.
 */
#ifndef LIGHT_H
#define LIGHT_H

#include <stdbool.h>
#include <stdint.h>

#include "light_plan.h"

// =============================================================================
// Public API
// =============================================================================

// The GPIOs a light may use on this board (bit n: GPIO n): all but the
// radio chip's, the console's and (Pimoroni) the PSRAM's.
uint64_t light_usable_pins(void);

// Whether `fitted` works on this board: light_fitted_valid() with
// light_usable_pins(), and rgb_pins on three different PWM outputs.
bool light_fitted_ok(const light_fitted_t *fitted);

// Sets up the light node_settings_light_fitted() describes (the board's own
// if that doesn't work here), letting go of the one before. Call at start
// and when the setting changes.
void light_begin(void);

// What the light can do: the board's own only switches.
light_can_t light_can(void);

// Whether the light is the board's own (on/off only).
bool light_is_board(void);

// Shows `colour` on a fitted light (a single-colour one: its brightest
// channel). Ignored for the board's own.
void light_put(light_rgb_t colour);

#endif // LIGHT_H
