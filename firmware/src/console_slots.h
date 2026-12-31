/*
 * What the four players of a console hold, as the service says
 * (protocol/tunnel.md §23, CONSOLE_INPUT), and what each controller shows the
 * console now.
 *
 * Of the sticks only the latest counts. Buttons are different: after a gap on
 * the network a press and its release can come together, so each change waits
 * its turn and is shown for one report at least. With no word from the
 * service for CONSOLE_SLOTS_SILENCE_MS everything is let go of. A turn that
 * nothing new is heard of stops much sooner: it would go on turning.
 *
 * Pure module: tested on the host.
 */

#ifndef CONSOLE_SLOTS_H
#define CONSOLE_SLOTS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pro_pad.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    CONSOLE_SLOTS = 4,
    // The service repeats itself every 100 ms, and the worst gap measured on
    // Wi-Fi is 168 ms (docs/wifi-latency.md): longer means the link is lost.
    CONSOLE_SLOTS_SILENCE_MS = 500,
    // Longer than the usual gaps; a real controller's motion is never the same
    // for as long.
    CONSOLE_SLOTS_TURN_MS = 100,
    CONSOLE_SLOTS_WAITING = 16, // button changes per slot; the oldest go first
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint32_t number; // of the state it came with
    uint32_t buttons;
} console_change_t;

typedef struct {
    bool             used;
    pro_pad_state_t  latest;
    uint32_t         number;   // of the state that last changed this slot
    uint32_t         moved_ms; // when its motion last changed
    console_change_t waiting[CONSOLE_SLOTS_WAITING];
    uint8_t          first;
    uint8_t          count;
    // How far its mouse has gone in all, as last heard; the first is only
    // where it starts.
    bool     mouse_known;
    uint16_t mouse_x;
    uint16_t mouse_y;
    uint8_t  mouse_wheel;
} console_slot_t;

// How far the mouse, one for all players, has yet to go.
typedef struct {
    int32_t x;     // right
    int32_t y;     // down
    int32_t wheel; // away from the hand
} console_mouse_t;

typedef struct {
    console_slot_t slot[CONSOLE_SLOTS];
    uint32_t       number;   // of the last state taken; 0: none yet
    uint32_t       heard_ms; // when the service last sent one
    console_mouse_t mouse;
} console_slots_t;

// =============================================================================
// Public API
// =============================================================================

// Nobody plays: at start-up, and when a service opens a new session (its
// numbers start again).
void console_slots_init(console_slots_t *slots);

// Takes a CONSOLE_INPUT payload. False, changing nothing, if it's malformed.
// One older than the last is only a sign of life.
bool console_slots_take(console_slots_t *slots, const uint8_t *payload, size_t length,
                        uint32_t now_ms);

// Whether a payload that was taken carries button changes: those the service
// repeats until they're confirmed.
bool console_slots_has_changes(const uint8_t *payload, size_t length);

// Whether somebody plays.
bool console_slots_used(const console_slots_t *slots);

// Whether somebody plays, but the service has been silent for too long.
bool console_slots_lost(const console_slots_t *slots, uint32_t now_ms);

// Takes as much of the mouse's way as one report holds: 16 bits right and
// down, 8 of the wheel. False if it hasn't moved.
bool console_slots_mouse(console_slots_t *slots, int16_t *x, int16_t *y, int8_t *wheel);

// Forgets the button changes that wait and the mouse's way: no console looks.
// What is held stays.
void console_slots_let_pass(console_slots_t *slots);

// What slot `index` shows in the report about to be made. Each call takes one
// button change that waits. Returns the number of the state shown, 0 if none.
uint32_t console_slots_show(console_slots_t *slots, uint8_t index, uint32_t now_ms,
                            pro_pad_state_t *state);

#endif
