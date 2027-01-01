/*
 * Tests for a TV box's reports (tv_report.h): what waits for the radio, and that nothing stays
 * pressed.
 */

#include <string.h>

#include "le.h"
#include "test_harness.h"
#include "tv_report.h"

static tv_queue_t queue;

static bool key(uint8_t usage)
{
    uint8_t data[8] = {0, 0, usage};
    return tv_queue_put(&queue, TV_REPORT_KEYBOARD, data, sizeof data);
}

static bool move(uint8_t buttons, int x, int wheel)
{
    uint8_t data[6] = {buttons};
    le_wr16(&data[1], (uint16_t)(int16_t)x);
    data[5] = (uint8_t)(int8_t)wheel;
    return tv_queue_put(&queue, TV_REPORT_MOUSE, data, sizeof data);
}

static bool pad(uint16_t buttons, uint16_t left_x)
{
    uint8_t data[13] = {0};
    le_wr16(data, buttons);
    data[2] = 8;
    le_wr16(&data[3], left_x);
    for (int at = 5; at < 11; at += 2) {
        le_wr16(&data[at], 0x8000);
    }
    return tv_queue_put(&queue, TV_REPORT_PAD, data, sizeof data);
}

// The input bits the descriptor gives each report.
static void the_descriptor_says_what_the_reports_hold(void)
{
    unsigned bits[TV_REPORT_COUNT + 1] = {0};
    unsigned id = 0, size = 0, count = 0, depth = 0;
    for (size_t at = 0; at < TV_REPORT_MAP_LENGTH;) {
        uint8_t  prefix = TV_REPORT_MAP[at++];
        unsigned length = (prefix & 3) == 3 ? 4 : prefix & 3;
        unsigned value  = 0;
        for (unsigned i = 0; i < length; i++) {
            value |= (unsigned)TV_REPORT_MAP[at++] << (8 * i);
        }
        switch (prefix & 0xFC) {
        case 0x84:
            id = value;
            break;
        case 0x74:
            size = value;
            break;
        case 0x94:
            count = value;
            break;
        case 0x80:
            CHECK(id >= 1 && id <= TV_REPORT_COUNT);
            bits[id] += size * count;
            break;
        case 0xA0:
            depth++;
            break;
        case 0xC0:
            depth--;
            break;
        default:
            break;
        }
    }
    CHECK(depth == 0);
    for (uint8_t each = 1; each <= TV_REPORT_COUNT; each++) {
        CHECK(bits[each] == 8u * tv_report_length(each));
    }
}

static void a_press_and_its_release_both_go(void)
{
    tv_report_t out;
    tv_queue_reset(&queue);
    CHECK(key(0) && queue.count == 0); // says nothing new
    CHECK(key(0x52) && key(0x52) && key(0));
    CHECK(queue.count == 2 && !tv_queue_held(&queue));
    CHECK(tv_queue_take(&queue, &out) && out.id == TV_REPORT_KEYBOARD && out.data[2] == 0x52);
    CHECK(tv_queue_take(&queue, &out) && out.data[2] == 0);
    CHECK(!tv_queue_take(&queue, &out));
}

static void movements_join_between_clicks(void)
{
    tv_report_t out;
    tv_queue_reset(&queue);
    CHECK(move(0, 20000, 1) && move(0, 20000, 2)); // as far as one report goes
    CHECK(queue.count == 1);
    CHECK(move(1, 5, 0) && move(1, 6, 0) && move(0, -1, 0));
    CHECK(queue.count == 3);
    CHECK(tv_queue_take(&queue, &out) && le_rd16(&out.data[1]) == 32767 && out.data[5] == 3);
    CHECK(tv_queue_take(&queue, &out) && out.data[0] == 1 && le_rd16(&out.data[1]) == 11);
    CHECK(tv_queue_take(&queue, &out) && out.data[0] == 0 && le_rd16(&out.data[1]) == 0xFFFF);
    CHECK(move(0, 0, 0) && queue.count == 0);
}

static void sticks_take_their_latest_place(void)
{
    tv_report_t out;
    tv_queue_reset(&queue);
    CHECK(pad(0, 0x8000) && queue.count == 0);
    CHECK(pad(0, 0x9000) && pad(0, 0xA000) && pad(1, 0xA000) && pad(1, 0xB000));
    CHECK(queue.count == 2 && tv_queue_held(&queue));
    CHECK(tv_queue_take(&queue, &out) && le_rd16(&out.data[3]) == 0xA000);
    CHECK(tv_queue_take(&queue, &out) && out.data[0] == 1 && le_rd16(&out.data[3]) == 0xB000);
}

static void everything_is_let_go(void)
{
    tv_report_t out;
    tv_queue_reset(&queue);
    CHECK(key(4) && pad(2, 0) && move(1, 0, 0));
    tv_queue_release(&queue);
    CHECK(!tv_queue_held(&queue) && queue.count == 6);
    while (tv_queue_take(&queue, &out)) {
    }
    CHECK(out.id == TV_REPORT_PAD && out.data[2] == 8 && le_rd16(&out.data[3]) == 0x8000);
}

static void a_full_queue_keeps_what_is_held_right(void)
{
    tv_report_t out;
    uint8_t     pressed = 0xFF;
    tv_queue_reset(&queue);
    CHECK(move(1, 0, 0));
    for (int i = 1; i < 200; i++) {
        CHECK(key((uint8_t)i));
    }
    CHECK(key(0) && queue.count == TV_REPORT_QUEUED);
    CHECK(tv_queue_take(&queue, &out) && out.id == TV_REPORT_MOUSE); // nothing says it anew
    while (tv_queue_take(&queue, &out)) {
        pressed = out.data[2];
    }
    CHECK(pressed == 0);
}

static void what_isnt_a_report_is_refused(void)
{
    uint8_t data[16] = {0};
    CHECK(!tv_queue_put(&queue, 0, data, 0) && !tv_queue_put(&queue, 5, data, 8));
    CHECK(!tv_queue_put(&queue, TV_REPORT_KEYBOARD, data, 7) &&
          !tv_queue_put(&queue, TV_REPORT_PAD, data, 14));
}

int main(void)
{
    RUN_TEST(the_descriptor_says_what_the_reports_hold);
    RUN_TEST(a_press_and_its_release_both_go);
    RUN_TEST(movements_join_between_clicks);
    RUN_TEST(sticks_take_their_latest_place);
    RUN_TEST(everything_is_let_go);
    RUN_TEST(a_full_queue_keeps_what_is_held_right);
    RUN_TEST(what_isnt_a_report_is_refused);
    return test_harness_summary();
}
