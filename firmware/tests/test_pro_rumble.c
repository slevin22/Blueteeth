/*
 * A Nintendo Switch's rumble (src/pro_rumble.c): each way it's packed, and
 * what goes on to the service.
 */

#include "le.h"
#include "pro_rumble.h"
#include "test_harness.h"

static const uint8_t OFF[8] = {0x00, 0x01, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40};

static pro_rumble_t rumble;
static uint8_t      out[PRO_RUMBLE_SIZE];

static void take(uint32_t left, uint32_t right)
{
    uint8_t bytes[PRO_RUMBLE_SIZE];
    le_wr32(bytes, left);
    le_wr32(&bytes[4], right);
    pro_rumble_take(&rumble, bytes);
}

// The strength codes read for the left actuator, high then low.
static bool reads(uint32_t high, uint32_t low)
{
    pro_rumble_read(&rumble, out);
    uint32_t word = le_rd32(out);
    return (word >> 9 & 0x7F) == high && (word >> 23 & 0x7F) == low;
}

static void test_the_plain_form_comes_out_as_it_went_in(void)
{
    pro_rumble_init(&rumble);
    CHECK(!pro_rumble_read(&rumble, out));
    CHECK(memcmp(out, OFF, sizeof OFF) == 0);
    for (uint32_t code = 1; code < 128; code++) {
        uint8_t bytes[PRO_RUMBLE_SIZE];
        le_wr32(bytes, 1u << 30 | code << 23 | 70u << 16 | (128 - code) << 9 | 60u << 2);
        le_wr32(&bytes[4], 0x40400100);
        pro_rumble_init(&rumble);
        pro_rumble_take(&rumble, bytes);
        CHECK(pro_rumble_read(&rumble, out));
        CHECK(memcmp(out, bytes, sizeof bytes) == 0);
    }
}

static void test_a_knock_between_two_readings_isnt_missed(void)
{
    pro_rumble_init(&rumble);
    take(1u << 30 | 100u << 23 | 64u << 16 | 64u << 2, 0);
    pro_rumble_take(&rumble, OFF);
    CHECK(reads(0, 100));
    CHECK(reads(0, 0));
    CHECK(memcmp(out, OFF, sizeof OFF) == 0);
}

static void test_steps(void)
{
    pro_rumble_init(&rumble);
    take(1u << 30 | 1u << 25 | 3u << 20, 0); // low full, high a whole power weaker
    CHECK(reads(127 - 32, 127));
    take(0, 0); // nothing new
    CHECK(reads(95, 127));
    // Three steps: low a little weaker each, high stays.
    take(3u << 30 | 30u << 25 | 24u << 20 | 30u << 15 | 24u << 10 | 30u << 5 | 24u, 0);
    CHECK(reads(95, 127)); // the strongest since the last reading
    CHECK(reads(95, 127 - 12));
    // Two steps: both off, then high to full.
    take(2u << 30 | 0u << 25 | 0u << 20 | 24u << 15 | 1u << 10, 0);
    CHECK(reads(127, 115));
    CHECK(reads(127, 0));
}

static void test_values_with_steps(void)
{
    pro_rumble_init(&rumble);
    // Two steps with a value for the low band; the high one full, then kept.
    take(2u << 30 | 90u << 23 | 1u << 18 | 24u << 13 | 24u << 8 | 64u << 1, 0);
    CHECK(reads(127, 90));
    // Three with a value for the high band; the low one kept, then off.
    take(1u << 30 | 50u << 23 | 24u << 18 | 24u << 13 | 0u << 8 | 24u << 3 | 2 | 1, 0);
    CHECK(reads(127, 90));
    CHECK(reads(50, 0));
}

int main(void)
{
    RUN_TEST(test_the_plain_form_comes_out_as_it_went_in);
    RUN_TEST(test_a_knock_between_two_readings_isnt_missed);
    RUN_TEST(test_steps);
    RUN_TEST(test_values_with_steps);
    return test_harness_summary();
}
