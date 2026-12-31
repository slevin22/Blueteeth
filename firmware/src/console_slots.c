/*
 * What a console's players hold. See console_slots.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_slots.h"

#include <string.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

// CONSOLE_INPUT (protocol/tunnel.md §23.1).
enum {
    INPUT_FIXED   = 5,  // number u32, slots used u8
    INPUT_SLOT    = 11, // buttons u24, four sticks u16; more may follow:
    INPUT_MOTION  = 23, // ...accelerometer and gyroscope, X, Y, Z i16 each
    INPUT_PULLED  = 25, // ...and how far the triggers are pulled, u8 each
    INPUT_MOUSE   = 30, // ...and how far a mouse has gone, X, Y u16, wheel u8
    INPUT_CHANGE  = 6,  // behind u16, slot u8, buttons u24
    INPUT_STICK   = 3,  // where a slot's sticks start
    STICK_HIGHEST = 0xFFF,
};

// =============================================================================
// Helpers
// =============================================================================

static uint32_t console_rd24(const uint8_t *in)
{
    return in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16);
}

// Whether number `a` comes after `b`, across the wrap.
static bool console_after(uint32_t a, uint32_t b)
{
    return (int32_t)(a - b) > 0;
}

// One slot's state, `length` bytes of it, INPUT_SLOT at least; without motion
// it lies flat. False if a stick is out of range.
static bool console_read_state(const uint8_t *in, size_t length, pro_pad_state_t *state)
{
    *state = PRO_PAD_NEUTRAL;
    if (length >= INPUT_MOTION) {
        for (size_t axis = 0; axis < 3; axis++) {
            state->accel[axis] = (int16_t)le_rd16(&in[INPUT_SLOT + 2 * axis]);
            state->gyro[axis]  = (int16_t)le_rd16(&in[INPUT_SLOT + 6 + 2 * axis]);
        }
    }
    state->buttons = console_rd24(in);
    state->left_x  = le_rd16(&in[INPUT_STICK]);
    state->left_y  = le_rd16(&in[INPUT_STICK + 2]);
    state->right_x = le_rd16(&in[INPUT_STICK + 4]);
    state->right_y = le_rd16(&in[INPUT_STICK + 6]);
    if (length >= INPUT_PULLED) {
        state->triggers[0] = in[INPUT_MOTION];
        state->triggers[1] = in[INPUT_MOTION + 1];
    }
    return state->left_x <= STICK_HIGHEST && state->left_y <= STICK_HIGHEST &&
           state->right_x <= STICK_HIGHEST && state->right_y <= STICK_HIGHEST;
}

static bool console_same_motion(const pro_pad_state_t *a, const pro_pad_state_t *b)
{
    return memcmp(a->accel, b->accel, sizeof a->accel) == 0 &&
           memcmp(a->gyro, b->gyro, sizeof a->gyro) == 0;
}

static bool console_same_state(const pro_pad_state_t *a, const pro_pad_state_t *b)
{
    return a->buttons == b->buttons && a->left_x == b->left_x && a->left_y == b->left_y &&
           a->right_x == b->right_x && a->right_y == b->right_y &&
           a->triggers[0] == b->triggers[0] && a->triggers[1] == b->triggers[1] &&
           console_same_motion(a, b);
}

// The mouse goes on by what its totals grew, across their wraps. A lost
// message so loses nothing.
static void console_move_mouse(console_mouse_t *mouse, console_slot_t *slot, const uint8_t *in)
{
    uint16_t x = le_rd16(&in[INPUT_PULLED]), y = le_rd16(&in[INPUT_PULLED + 2]);
    uint8_t  wheel = in[INPUT_PULLED + 4];
    if (slot->mouse_known) {
        mouse->x += (int16_t)(uint16_t)(x - slot->mouse_x);
        mouse->y += (int16_t)(uint16_t)(y - slot->mouse_y);
        mouse->wheel += (int8_t)(uint8_t)(wheel - slot->mouse_wheel);
    }
    slot->mouse_known = true;
    slot->mouse_x     = x;
    slot->mouse_y     = y;
    slot->mouse_wheel = wheel;
}

static int32_t console_part(int32_t *rest, int32_t most)
{
    int32_t part = *rest > most ? most : *rest < -most ? -most : *rest;
    *rest -= part;
    return part;
}

static void console_add_change(console_slot_t *slot, uint32_t number, uint32_t buttons)
{
    if (slot->count == CONSOLE_SLOTS_WAITING) {
        slot->first = (uint8_t)((slot->first + 1) % CONSOLE_SLOTS_WAITING);
        slot->count--;
    }
    slot->waiting[(slot->first + slot->count) % CONSOLE_SLOTS_WAITING] =
        (console_change_t){.number = number, .buttons = buttons};
    slot->count++;
}

// The buttons the slot will show once nothing waits.
static uint32_t console_last_buttons(const console_slot_t *slot)
{
    if (slot->count == 0) {
        return slot->latest.buttons;
    }
    return slot->waiting[(slot->first + slot->count - 1) % CONSOLE_SLOTS_WAITING].buttons;
}

static bool console_silent(const console_slots_t *slots, uint32_t now_ms)
{
    return slots->number == 0 || now_ms - slots->heard_ms >= CONSOLE_SLOTS_SILENCE_MS;
}

// =============================================================================
// Public API
// =============================================================================

void console_slots_init(console_slots_t *slots)
{
    memset(slots, 0, sizeof *slots);
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        slots->slot[i].latest = PRO_PAD_NEUTRAL;
    }
}

bool console_slots_take(console_slots_t *slots, const uint8_t *payload, size_t length,
                        uint32_t now_ms)
{
    if (length < INPUT_FIXED) {
        return false;
    }
    uint32_t number = le_rd32(payload);
    uint8_t  used   = payload[4];
    if (number == 0 || used >> CONSOLE_SLOTS != 0) {
        return false;
    }
    // All of it is checked before any of it counts.
    pro_pad_state_t state[CONSOLE_SLOTS];
    const uint8_t  *mouse[CONSOLE_SLOTS] = {NULL};
    size_t          at                   = INPUT_FIXED;
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        state[i] = PRO_PAD_NEUTRAL;
        if ((used >> i & 1) == 0) {
            continue;
        }
        if (at >= length || payload[at] < INPUT_SLOT || length - at - 1 < payload[at] ||
            !console_read_state(&payload[at + 1], payload[at], &state[i])) {
            return false;
        }
        mouse[i] = payload[at] >= INPUT_MOUSE ? &payload[at + 1] : NULL;
        at += 1u + payload[at];
    }
    const size_t changes = at;
    if ((length - changes) % INPUT_CHANGE != 0) {
        return false;
    }
    for (at = changes; at < length; at += INPUT_CHANGE) {
        if (payload[at + 2] >= CONSOLE_SLOTS) {
            return false;
        }
    }

    bool     first  = slots->number == 0;
    uint32_t done   = slots->number;
    slots->heard_ms = now_ms;
    if (!first && !console_after(number, done)) {
        return true;
    }
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        console_slot_t *slot = &slots->slot[i];
        bool            now  = (used >> i & 1) != 0;
        if (now != slot->used) { // somebody else's, or nobody's: nothing held stays
            memset(slot, 0, sizeof *slot);
            slot->latest = PRO_PAD_NEUTRAL;
            slot->used   = now;
            slot->number = number;
        }
    }
    for (at = changes; at < length; at += INPUT_CHANGE) {
        uint32_t        of   = number - le_rd16(&payload[at]);
        console_slot_t *slot = &slots->slot[payload[at + 2]];
        if (slot->used && (first || console_after(of, done))) {
            console_add_change(slot, of, console_rd24(&payload[at + 3]));
        }
    }
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        console_slot_t *slot = &slots->slot[i];
        if (console_last_buttons(slot) != state[i].buttons) { // its change was let go of
            console_add_change(slot, number, state[i].buttons);
        }
        if (!console_same_motion(&slot->latest, &state[i])) {
            slot->moved_ms = now_ms;
        }
        if (mouse[i] != NULL) {
            console_move_mouse(&slots->mouse, slot, mouse[i]);
        }
        if (!console_same_state(&slot->latest, &state[i])) {
            slot->latest = state[i];
            slot->number = number;
        }
    }
    slots->number = number;
    return true;
}

bool console_slots_has_changes(const uint8_t *payload, size_t length)
{
    size_t at = INPUT_FIXED;
    for (size_t i = 0; i < CONSOLE_SLOTS && at < length; i++) {
        if ((payload[4] >> i & 1) != 0) {
            at += 1u + payload[at];
        }
    }
    return at < length;
}

bool console_slots_used(const console_slots_t *slots)
{
    bool used = false;
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        used = used || slots->slot[i].used;
    }
    return used;
}

bool console_slots_lost(const console_slots_t *slots, uint32_t now_ms)
{
    return console_slots_used(slots) && console_silent(slots, now_ms);
}

bool console_slots_mouse(console_slots_t *slots, int16_t *x, int16_t *y, int8_t *wheel)
{
    *x     = (int16_t)console_part(&slots->mouse.x, INT16_MAX);
    *y     = (int16_t)console_part(&slots->mouse.y, INT16_MAX);
    *wheel = (int8_t)console_part(&slots->mouse.wheel, INT8_MAX);
    return *x != 0 || *y != 0 || *wheel != 0;
}

void console_slots_let_pass(console_slots_t *slots)
{
    memset(&slots->mouse, 0, sizeof slots->mouse);
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        slots->slot[i].count = 0;
    }
}

uint32_t console_slots_show(console_slots_t *slots, uint8_t index, uint32_t now_ms,
                            pro_pad_state_t *state)
{
    *state = PRO_PAD_NEUTRAL;
    if (index >= CONSOLE_SLOTS) {
        return 0;
    }
    console_slot_t *slot = &slots->slot[index];
    if (!slot->used || console_silent(slots, now_ms)) {
        slot->count = 0; // too old to be pressed now
        return 0;
    }
    *state = slot->latest;
    if (now_ms - slot->moved_ms >= CONSOLE_SLOTS_TURN_MS) {
        memset(state->gyro, 0, sizeof state->gyro);
    }
    if (slot->count == 0) {
        return slot->number;
    }
    console_change_t change = slot->waiting[slot->first];
    slot->first             = (uint8_t)((slot->first + 1) % CONSOLE_SLOTS_WAITING);
    slot->count--;
    state->buttons = change.buttons;
    return change.number;
}
