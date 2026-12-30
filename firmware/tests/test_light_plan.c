// light_plan.c: fitted lights are checked, and each state shows its colours.
#include "light_plan.h"
#include "test_harness.h"

static const uint64_t PINS_0_TO_22 = ((uint64_t)1 << 23) - 1;

static light_fitted_t fitted(uint8_t kind, uint8_t a, uint8_t b, uint8_t c, uint8_t flags)
{
    light_fitted_t f = {kind, {a, b, c}, flags};
    return f;
}

static void the_fitted_light_is_checked(void)
{
    light_fitted_t board = light_fitted_board();
    CHECK(light_fitted_valid(&board, 0));
    light_fitted_t f = fitted(LIGHT_KIND_PIN, 15, LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_FLAG_INVERTED);
    CHECK(light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_PIN, 25, LIGHT_NO_PIN, LIGHT_NO_PIN, 0); // the radio chip's
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_PIN, 15, 16, LIGHT_NO_PIN, 0); // a pin it doesn't use
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_WS2812, 15, LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_FLAG_INVERTED);
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22)); // a flag it hasn't
    f = fitted(LIGHT_KIND_WS2812, 15, LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_FLAG_RGB_ORDER);
    CHECK(light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_RGB_PINS, 10, 11, 12, 0);
    CHECK(light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_RGB_PINS, 10, 11, 11, 0); // twice
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(LIGHT_KIND_RGB_PINS, 10, 11, LIGHT_NO_PIN, 0);
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22));
    f = fitted(4, LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_NO_PIN, 0);
    CHECK(!light_fitted_valid(&f, PINS_0_TO_22));

    uint8_t        bytes[LIGHT_FITTED_LEN];
    light_fitted_t back;
    f = fitted(LIGHT_KIND_RGB_PINS, 10, 11, 12, LIGHT_FLAG_INVERTED);
    light_fitted_to_bytes(&f, bytes);
    CHECK(light_fitted_from_bytes(bytes, LIGHT_FITTED_LEN, &back));
    CHECK(back.kind == f.kind && back.pins[2] == 12 && back.flags == LIGHT_FLAG_INVERTED);
    CHECK(!light_fitted_from_bytes(bytes, 4, &back));
    CHECK(light_level_valid(5) && light_level_valid(100));
    CHECK(!light_level_valid(4) && !light_level_valid(101));
}

static void each_state_has_its_colour(void)
{
    uint32_t    next;
    light_rgb_t c = light_frame(LIGHT_SHOW_CONNECTED, false, 0, 100, true, &next);
    CHECK(c.green > 0 && c.red == 0 && c.blue == 0); // dim green
    CHECK(next == 100);
    c = light_frame(LIGHT_SHOW_CONNECTED, true, 0, 100, true, &next);
    CHECK(c.green > 0); // in Quiet too

    // Standing by: a blue pulse, drawn every frame, brightest half way.
    light_rgb_t low  = light_frame(LIGHT_SHOW_STANDBY, false, 0, 100, true, &next);
    light_rgb_t high = light_frame(LIGHT_SHOW_STANDBY, false, 1500, 100, true, &next);
    CHECK(next == LIGHT_FRAME_MS);
    CHECK(low.blue > 0 && high.blue > low.blue && high.red == 0 && high.green == 0);

    // Pairing: blue on, then off.
    c = light_frame(LIGHT_SHOW_PAIRING, false, 60, 100, true, &next);
    CHECK(c.blue > 0 && next == 90); // until it goes out
    c = light_frame(LIGHT_SHOW_PAIRING, false, 160, 100, true, &next);
    CHECK(c.blue == 0);

    // Identify: white.
    c = light_frame(LIGHT_SHOW_IDENTIFY, false, 0, 100, true, &next);
    CHECK(c.red > 0 && c.red == c.green && c.green == c.blue);

    // Bluetooth off: three amber flashes, then dark until 2 s.
    int lit = 0;
    for (uint32_t ms = 0; ms < 2000; ms += 10) {
        c = light_frame(LIGHT_SHOW_BT_OFF, false, ms, 100, true, &next);
        if (c.red > 0 && (ms == 0 || light_frame(LIGHT_SHOW_BT_OFF, false, ms - 10, 100, true, &next).red == 0)) {
            lit++;
        }
        if (c.red > 0) {
            CHECK(c.green > 0 && c.green < c.red && c.blue == 0);
        }
    }
    CHECK(lit == 3);

    // Quiet standing by: one short blip every 4 s.
    c = light_frame(LIGHT_SHOW_STANDBY, true, 40, 100, true, &next);
    CHECK(c.blue > 0 && next == 40);
    c = light_frame(LIGHT_SHOW_STANDBY, true, 2000, 100, true, &next);
    CHECK(c.blue == 0 && next == 100);

    c = light_frame(LIGHT_SHOW_OFF, false, 0, 100, true, &next);
    CHECK(c.red == 0 && c.green == 0 && c.blue == 0);
}

// Flashes in one round of 2 s, and how long the light is on in it.
static int flashes_of(light_show_t show, int *lit_ms)
{
    int      flashes = 0;
    uint32_t next;
    *lit_ms = 0;
    for (uint32_t ms = 0; ms < 2000; ms += 10) {
        bool lit    = light_frame(show, false, ms, 100, false, &next).red > 0;
        bool before = light_frame(show, false, ms + 1990, 100, false, &next).red > 0;
        flashes += lit && !before ? 1 : 0;
        *lit_ms += lit ? 10 : 0;
    }
    return flashes;
}

static void a_consoles_node_shows_its_phase(void)
{
    int lit_ms;
    CHECK(flashes_of(LIGHT_SHOW_JOINING, &lit_ms) == 1 && lit_ms == 150);
    CHECK(flashes_of(LIGHT_SHOW_SEARCHING, &lit_ms) == 2 && lit_ms == 300);
    CHECK(flashes_of(LIGHT_SHOW_NO_CONSOLE, &lit_ms) == 1 && lit_ms == 1850); // out once
    CHECK(flashes_of(LIGHT_SHOW_CONNECTED, &lit_ms) == 0 && lit_ms == 2000);  // solid
    // The switch of the USB port, over two of its three rounds.
    CHECK(flashes_of(LIGHT_SHOW_TO_COMPUTER, &lit_ms) == 2 && lit_ms == 1400);
    CHECK(flashes_of(LIGHT_SHOW_TO_CONSOLE, &lit_ms) == 4 && lit_ms == 480);
}

static void a_single_colour_light_and_brightness(void)
{
    uint32_t    next;
    light_rgb_t full = light_frame(LIGHT_SHOW_CONNECTED, false, 0, 100, false, &next);
    CHECK(full.red == full.green && full.green == full.blue && full.red > 0);
    light_rgb_t dim = light_frame(LIGHT_SHOW_CONNECTED, false, 0, 50, false, &next);
    CHECK(dim.red > 0 && dim.red < full.red);
    light_rgb_t least = light_frame(LIGHT_SHOW_STANDBY, false, 0, LIGHT_LEVEL_MIN, true, &next);
    CHECK(least.blue == 1); // dimmed, never out
}

int main(void)
{
    the_fitted_light_is_checked();
    each_state_has_its_colour();
    a_consoles_node_shows_its_phase();
    a_single_colour_light_and_brightness();
    return test_harness_summary();
}
