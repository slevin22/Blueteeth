/*
 * Unit tests for console_slots (src/console_slots.c): what a console's four
 * players hold, from CONSOLE_INPUT (protocol/tunnel.md §23.1), and what each
 * report shows of it.
 */

#include <stdint.h>

#include "console_slots.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

typedef struct {
    uint16_t behind;
    uint8_t  slot;
    uint32_t buttons;
} change_t;

static console_slots_t slots;
static pro_pad_state_t shown;
static uint8_t         message[256];

static size_t put(size_t at, uint32_t value, size_t bytes)
{
    for (size_t i = 0; i < bytes; i++) {
        message[at++] = (uint8_t)(value >> (8 * i));
    }
    return at;
}

// Writes a message with the same state length for every used slot.
static size_t build(uint32_t number, uint8_t used, const pro_pad_state_t *states,
                    uint8_t slot_length, const change_t *changes, size_t count)
{
    size_t at = put(0, number, 4);
    at        = put(at, used, 1);
    for (size_t i = 0; i < CONSOLE_SLOTS; i++) {
        if ((used >> i & 1) == 0) {
            continue;
        }
        at = put(at, slot_length, 1);
        at = put(at, states->buttons, 3);
        at = put(at, states->left_x, 2);
        at = put(at, states->left_y, 2);
        at = put(at, states->right_x, 2);
        at = put(at, states->right_y, 2);
        for (size_t extra = 11; extra < slot_length; extra++) {
            at = put(at, 0xEE, 1);
        }
        states++;
    }
    for (size_t i = 0; i < count; i++) {
        at = put(at, changes[i].behind, 2);
        at = put(at, changes[i].slot, 1);
        at = put(at, changes[i].buttons, 3);
    }
    return at;
}

static pro_pad_state_t held(uint32_t buttons)
{
    pro_pad_state_t state = PRO_PAD_NEUTRAL;
    state.buttons         = buttons;
    return state;
}

// One player in slot 0.
static bool take(uint32_t number, uint32_t buttons, const change_t *changes, size_t count,
                 uint32_t now_ms)
{
    pro_pad_state_t state  = held(buttons);
    size_t          length = build(number, 1, &state, 11, changes, count);
    return console_slots_take(&slots, message, length, now_ms);
}

static uint32_t show(uint8_t index, uint32_t now_ms)
{
    return console_slots_show(&slots, index, now_ms, &shown);
}

static bool neutral(void)
{
    return shown.buttons == 0 && shown.left_x == PRO_PAD_STICK_CENTRE &&
           shown.left_y == PRO_PAD_STICK_CENTRE && shown.right_x == PRO_PAD_STICK_CENTRE &&
           shown.right_y == PRO_PAD_STICK_CENTRE;
}

// =============================================================================
// Tests
// =============================================================================

static void nothing_is_shown_before_the_first_message(void)
{
    console_slots_init(&slots);
    for (uint8_t i = 0; i <= CONSOLE_SLOTS; i++) {
        CHECK(show(i, 0) == 0);
        CHECK(neutral());
    }
    CHECK(!console_slots_used(&slots));
    CHECK(!console_slots_lost(&slots, 10000));
}

static void a_press_and_its_release_are_each_shown_once_in_order(void)
{
    static const change_t TAP[2] = {{2, 0, PRO_PAD_A}, {1, 0, 0}};
    console_slots_init(&slots);
    CHECK(take(10, PRO_PAD_B, TAP, 2, 0));
    CHECK(console_slots_has_changes(message, 5 + 12 + 12));
    CHECK(!console_slots_has_changes(message, 5 + 12));
    CHECK(show(0, 0) == 8 && shown.buttons == PRO_PAD_A);
    CHECK(show(0, 0) == 9 && shown.buttons == 0);
    CHECK(show(0, 0) == 10 && shown.buttons == PRO_PAD_B);
    CHECK(show(0, 0) == 10 && shown.buttons == PRO_PAD_B);
}

static void a_repeated_or_older_message_presses_nothing_again(void)
{
    static const change_t TAP[2] = {{1, 0, PRO_PAD_A}, {0, 0, 0}};
    console_slots_init(&slots);
    CHECK(take(10, 0, TAP, 2, 0));
    CHECK(show(0, 0) == 9 && shown.buttons == PRO_PAD_A);
    CHECK(show(0, 0) == 10 && shown.buttons == 0);

    CHECK(take(10, 0, TAP, 2, 100));
    CHECK(show(0, 100) == 10 && shown.buttons == 0);
    CHECK(take(9, PRO_PAD_X, TAP, 2, 200));
    CHECK(show(0, 200) == 10 && shown.buttons == 0);
}

static void of_the_sticks_only_the_latest_counts(void)
{
    pro_pad_state_t first  = {.left_y = 1, .right_x = 2, .right_y = 3};
    pro_pad_state_t second = {.left_x = 0xFFF, .left_y = 0x800, .right_x = 0x123, .right_y = 0x456};
    console_slots_init(&slots);
    CHECK(console_slots_take(&slots, message, build(1, 1, &first, 11, NULL, 0), 0));
    CHECK(console_slots_take(&slots, message, build(2, 1, &second, 11, NULL, 0), 10));
    for (int i = 0; i < 2; i++) {
        CHECK(show(0, 10) == 2);
        CHECK(shown.left_x == 0xFFF && shown.left_y == 0x800);
        CHECK(shown.right_x == 0x123 && shown.right_y == 0x456);
    }
}

static void silence_lets_go_of_everything_until_heard_again(void)
{
    console_slots_init(&slots);
    CHECK(take(5, PRO_PAD_A, NULL, 0, 1000));
    CHECK(show(0, 1000) == 5 && shown.buttons == PRO_PAD_A);
    CHECK(show(0, 1499) == 5 && shown.buttons == PRO_PAD_A);
    CHECK(!console_slots_lost(&slots, 1499));
    CHECK(console_slots_lost(&slots, 1500));
    CHECK(show(0, 1500) == 0);
    CHECK(neutral());

    CHECK(take(5, PRO_PAD_A, NULL, 0, 2000));
    CHECK(!console_slots_lost(&slots, 2000));
    CHECK(show(0, 2000) == 5 && shown.buttons == PRO_PAD_A);
}

static void a_slot_changes_hands_with_nothing_held(void)
{
    pro_pad_state_t       both[2] = {held(PRO_PAD_A), held(PRO_PAD_B)};
    static const change_t TAP[1]  = {{1, 1, PRO_PAD_X}};
    console_slots_init(&slots);
    CHECK(console_slots_take(&slots, message, build(5, 3, both, 11, TAP, 1), 0));

    // Slot 1 goes, its press still waiting.
    CHECK(console_slots_take(&slots, message, build(6, 1, both, 11, NULL, 0), 10));
    CHECK(show(1, 10) == 0);
    CHECK(neutral());
    CHECK(show(0, 10) != 0 && shown.buttons == PRO_PAD_A);

    pro_pad_state_t again[2] = {held(PRO_PAD_A), PRO_PAD_NEUTRAL};
    CHECK(console_slots_take(&slots, message, build(7, 3, again, 11, NULL, 0), 20));
    CHECK(show(1, 20) == 7);
    CHECK(neutral());
}

static void more_changes_than_can_wait_still_end_at_the_last_state(void)
{
    enum { COUNT = CONSOLE_SLOTS_WAITING + 5 };
    change_t changes[COUNT];
    for (int i = 0; i < COUNT; i++) {
        changes[i] = (change_t){(uint16_t)(COUNT - 1 - i), 0, i % 2 == 0 ? PRO_PAD_A : 0};
    }
    console_slots_init(&slots);
    CHECK(take(100, PRO_PAD_A, changes, COUNT, 0));
    // The oldest five went.
    CHECK(show(0, 0) == 100 - (CONSOLE_SLOTS_WAITING - 1));
    for (int i = 1; i < CONSOLE_SLOTS_WAITING; i++) {
        CHECK(show(0, 0) == (uint32_t)(100 - (CONSOLE_SLOTS_WAITING - 1) + i));
    }
    CHECK(shown.buttons == PRO_PAD_A);
    CHECK(show(0, 0) != 0 && shown.buttons == PRO_PAD_A);
}

static bool refused(size_t length)
{
    console_slots_t before;
    memcpy(&before, &slots, sizeof before);
    return !console_slots_take(&slots, message, length, 50) &&
           memcmp(&before, &slots, sizeof before) == 0;
}

static void a_malformed_message_is_refused_and_changes_nothing(void)
{
    pro_pad_state_t       both[2] = {held(PRO_PAD_A), held(PRO_PAD_B)};
    static const change_t TWO[2]  = {{1, 0, PRO_PAD_X}, {0, 1, PRO_PAD_B}};
    console_slots_init(&slots);
    CHECK(take(1, PRO_PAD_Y, NULL, 0, 0));

    const size_t states = 5 + 2 * 12;
    const size_t full   = build(2, 3, both, 11, TWO, 2);
    for (size_t length = 0; length < full; length++) {
        if (length < states || (length - states) % 6 != 0) {
            CHECK(refused(length));
        }
    }
    for (size_t stick = 0; stick < 4; stick++) {
        build(2, 3, both, 11, TWO, 2);
        put(5 + 12 + 4 + 2 * stick, 0x1000, 2);
        CHECK(refused(full));
    }
    build(2, 3, both, 11, TWO, 2);
    message[5] = 10; // too short a slot
    CHECK(refused(full));
    build(2, 3, both, 11, TWO, 2);
    message[states + 2] = CONSOLE_SLOTS;
    CHECK(refused(full));
    build(2, 3, both, 11, TWO, 2);
    message[4] = 0x13;
    CHECK(refused(full));
    CHECK(refused(build(0, 3, both, 11, TWO, 2)));

    CHECK(console_slots_take(&slots, message, build(2, 3, both, 13, NULL, 0), 50));
    CHECK(show(0, 50) == 1 && shown.buttons == PRO_PAD_Y); // still waiting
    CHECK(show(0, 50) == 2 && shown.buttons == PRO_PAD_A);
    CHECK(show(1, 50) == 2 && shown.buttons == PRO_PAD_B);
}

static void numbers_wrap_and_carry_on(void)
{
    static const change_t TAP[1] = {{2, 0, PRO_PAD_A}};
    console_slots_init(&slots);
    CHECK(take(0xFFFFFFFF, 0, NULL, 0, 0));
    CHECK(show(0, 0) == 0xFFFFFFFF);
    // The press was made with number 0xFFFFFFFF already taken: not again.
    CHECK(take(1, 0, TAP, 1, 10));
    CHECK(show(0, 10) == 0xFFFFFFFF && shown.buttons == 0);
    CHECK(take(2, PRO_PAD_B, NULL, 0, 20));
    CHECK(show(0, 20) == 2 && shown.buttons == PRO_PAD_B);
    CHECK(take(0xFFFFFFFF, PRO_PAD_X, NULL, 0, 30)); // older
    CHECK(show(0, 30) == 2 && shown.buttons == PRO_PAD_B);
}

static void motion_is_read_and_a_turn_ends_when_nothing_new_comes(void)
{
    pro_pad_state_t state = held(0);
    console_slots_init(&slots);
    size_t length = build(1, 1, &state, 23, NULL, 0);
    for (size_t i = 0; i < 6; i++) {
        put(5 + 12 + 2 * i, (uint32_t)(-1 - (int32_t)i), 2);
    }
    CHECK(console_slots_take(&slots, message, length, 0));
    CHECK(show(0, 99) == 1);
    CHECK(shown.accel[0] == -1 && shown.accel[2] == -3);
    CHECK(shown.gyro[0] == -4 && shown.gyro[2] == -6);
    // Another state with the same motion doesn't keep it turning.
    put(0, 2, 4);
    put(5 + 4, 0x900, 2);
    CHECK(console_slots_take(&slots, message, length, 99));
    CHECK(show(0, 100) == 2 && shown.left_x == 0x900);
    CHECK(shown.accel[2] == -3 && shown.gyro[0] == 0 && shown.gyro[2] == 0);
    // Without motion, as from an older service, it lies flat.
    CHECK(take(3, 0, NULL, 0, 110));
    CHECK(show(0, 110) == 3 && shown.accel[0] == 0 && shown.accel[2] == PRO_PAD_ONE_G);
}

static void presses_nobody_looked_at_are_not_shown_later(void)
{
    static const change_t TAP[2] = {{1, 0, PRO_PAD_HOME}, {0, 0, PRO_PAD_B}};
    console_slots_init(&slots);
    CHECK(take(1, 0, NULL, 0, 0));
    CHECK(take(3, PRO_PAD_B, TAP, 2, 10));
    console_slots_let_pass(&slots);
    CHECK(show(0, 20) == 3 && shown.buttons == PRO_PAD_B); // still held
    CHECK(show(0, 20) == 3 && shown.buttons == PRO_PAD_B);
}

static void a_mouse_goes_by_what_its_totals_grew(void)
{
    // One player's totals follow the triggers, 25 bytes in.
    int16_t x, y;
    int8_t  wheel;
    console_slots_init(&slots);
    const struct {
        uint16_t x, y;
        uint8_t  wheel;
        int16_t  went_x, went_y;
        int8_t   went_wheel;
    } STEPS[] = {
        {500, 65530, 3, 0, 0, 0}, // where it starts
        {510, 4, 1, 10, 10, -2},
        {400, 4, 1, -110, 0, 0},
    };
    uint32_t number = 1;
    for (size_t i = 0; i < sizeof STEPS / sizeof STEPS[0]; i++) {
        pro_pad_state_t state  = held(0);
        size_t          length = build(number++, 1, &state, 30, NULL, 0);
        size_t          at     = put(5 + 1 + 25, STEPS[i].x, 2);
        put(put(at, STEPS[i].y, 2), STEPS[i].wheel, 1);
        CHECK(console_slots_take(&slots, message, length, 0));
        CHECK(console_slots_take(&slots, message, length, 0)); // again: no further
        bool moved = console_slots_mouse(&slots, &x, &y, &wheel);
        CHECK(moved == (i != 0));
        CHECK(x == STEPS[i].went_x && y == STEPS[i].went_y && wheel == STEPS[i].went_wheel);
        CHECK(!console_slots_mouse(&slots, &x, &y, &wheel));
    }
    // More than a report holds goes in several.
    slots.mouse.wheel = 200;
    CHECK(console_slots_mouse(&slots, &x, &y, &wheel) && wheel == 127);
    CHECK(console_slots_mouse(&slots, &x, &y, &wheel) && wheel == 73);
    // Nobody looks.
    slots.mouse.x = 5;
    console_slots_let_pass(&slots);
    CHECK(!console_slots_mouse(&slots, &x, &y, &wheel));
}

int main(void)
{
    RUN_TEST(a_mouse_goes_by_what_its_totals_grew);
    RUN_TEST(nothing_is_shown_before_the_first_message);
    RUN_TEST(a_press_and_its_release_are_each_shown_once_in_order);
    RUN_TEST(a_repeated_or_older_message_presses_nothing_again);
    RUN_TEST(of_the_sticks_only_the_latest_counts);
    RUN_TEST(silence_lets_go_of_everything_until_heard_again);
    RUN_TEST(a_slot_changes_hands_with_nothing_held);
    RUN_TEST(more_changes_than_can_wait_still_end_at_the_last_state);
    RUN_TEST(a_malformed_message_is_refused_and_changes_nothing);
    RUN_TEST(numbers_wrap_and_carry_on);
    RUN_TEST(motion_is_read_and_a_turn_ends_when_nothing_new_comes);
    RUN_TEST(presses_nobody_looked_at_are_not_shown_later);
    return test_harness_summary();
}
