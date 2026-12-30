// light_plan.c: fitted lights are checked, and each state shows its colours.
#include "light_plan.h"

#include <stddef.h>

#include "test_harness.h"

static const uint64_t PINS_0_TO_22 = ((uint64_t)1 << 23) - 1;

static light_look_t look(light_can_t can, uint8_t level, bool quiet)
{
    light_look_t l = {can, level, quiet, false};
    return l;
}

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
    light_rgb_t c = light_frame(LIGHT_SHOW_CONNECTED, look(LIGHT_CAN_COLOUR, 100, false), 0, &next);
    CHECK(c.blue > 0 && c.red == 0 && c.green == 0); // steady blue: a computer's
    CHECK(next == 100);
    c = light_frame(LIGHT_SHOW_CONNECTED, look(LIGHT_CAN_COLOUR, 100, true), 0, &next);
    CHECK(c.blue > 0); // in Quiet too

    // Standing by: a blue pulse, drawn every frame, brightest half way.
    light_rgb_t low = light_frame(LIGHT_SHOW_STANDBY, look(LIGHT_CAN_COLOUR, 100, false), 0, &next);
    light_rgb_t high =
        light_frame(LIGHT_SHOW_STANDBY, look(LIGHT_CAN_COLOUR, 100, false), 1500, &next);
    CHECK(next == LIGHT_FRAME_MS);
    CHECK(low.blue > 0 && high.blue > low.blue && high.red == 0 && high.green == 0);

    // Pairing: blue on, then off.
    c = light_frame(LIGHT_SHOW_PAIRING, look(LIGHT_CAN_COLOUR, 100, false), 60, &next);
    CHECK(c.blue > 0 && next == 90); // until it goes out
    c = light_frame(LIGHT_SHOW_PAIRING, look(LIGHT_CAN_COLOUR, 100, false), 160, &next);
    CHECK(c.blue == 0);

    // Identify: white.
    c = light_frame(LIGHT_SHOW_IDENTIFY, look(LIGHT_CAN_COLOUR, 100, false), 0, &next);
    CHECK(c.red > 0 && c.red == c.green && c.green == c.blue);

    // Bluetooth off: three amber flashes, then dark until 2 s.
    int lit = 0;
    for (uint32_t ms = 0; ms < 2000; ms += 10) {
        c = light_frame(LIGHT_SHOW_BT_OFF, look(LIGHT_CAN_COLOUR, 100, false), ms, &next);
        if (c.red > 0 && (ms == 0 || light_frame(LIGHT_SHOW_BT_OFF,
                                                 look(LIGHT_CAN_COLOUR, 100, false), ms - 10, &next)
                                             .red == 0)) {
            lit++;
        }
        if (c.red > 0) {
            CHECK(c.green > 0 && c.green < c.red && c.blue == 0);
        }
    }
    CHECK(lit == 3);

    // Quiet standing by: one short blip every 4 s.
    c = light_frame(LIGHT_SHOW_STANDBY, look(LIGHT_CAN_COLOUR, 100, true), 40, &next);
    CHECK(c.blue > 0 && next == 40);
    c = light_frame(LIGHT_SHOW_STANDBY, look(LIGHT_CAN_COLOUR, 100, true), 2000, &next);
    CHECK(c.blue == 0 && next == 100);

    c = light_frame(LIGHT_SHOW_OFF, look(LIGHT_CAN_COLOUR, 100, false), 0, &next);
    CHECK(c.red == 0 && c.green == 0 && c.blue == 0);
}

// Flashes in one round of 2 s, and how long the light is on in it.
static int flashes_of(light_show_t show, int *lit_ms)
{
    int      flashes = 0;
    uint32_t next;
    *lit_ms = 0;
    for (uint32_t ms = 0; ms < 2000; ms += 10) {
        bool lit = light_frame(show, look(LIGHT_CAN_SWITCH, 100, false), ms, &next).red > 0;
        bool before =
            light_frame(show, look(LIGHT_CAN_SWITCH, 100, false), ms + 1990, &next).red > 0;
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
}

// Flashes of a confirmation, how long it's lit, and that it's out for the
// first and the last second.
static bool confirms(light_show_t show, int flashes, int lit_ms)
{
    uint32_t next;
    bool     before = false;
    for (uint32_t ms = 0; ms < LIGHT_CONFIRM_MS; ms += 10) {
        bool lit = light_frame(show, look(LIGHT_CAN_SWITCH, 100, false), ms, &next).red > 0;
        if (lit && (ms < 1000 || ms >= LIGHT_CONFIRM_MS - 1000)) {
            return false;
        }
        flashes -= lit && !before ? 1 : 0;
        lit_ms -= lit ? 10 : 0;
        before = lit;
    }
    return flashes == 0 && lit_ms == 0;
}

static void the_button_s_switch_is_confirmed(void)
{
    CHECK(confirms(LIGHT_SHOW_TO_COMPUTER, 2, 2000));
    CHECK(confirms(LIGHT_SHOW_TO_CONSOLE, 5, 1000));
}

static void a_single_colour_light_and_brightness(void)
{
    uint32_t    next;
    light_rgb_t full =
        light_frame(LIGHT_SHOW_CONNECTED, look(LIGHT_CAN_SWITCH, 100, false), 0, &next);
    CHECK(full.red == full.green && full.green == full.blue && full.red > 0);
    light_rgb_t dim =
        light_frame(LIGHT_SHOW_CONNECTED, look(LIGHT_CAN_SWITCH, 50, false), 0, &next);
    CHECK(dim.red > 0 && dim.red < full.red);
    light_rgb_t least =
        light_frame(LIGHT_SHOW_STANDBY, look(LIGHT_CAN_COLOUR, LIGHT_LEVEL_MIN, false), 0, &next);
    CHECK(least.blue == 1); // dimmed, never out
}

// Brightest and faintest in 2 s, and whether every lit frame is purple.
static void seen(light_show_t show, light_can_t can, int *high, int *low, bool *purple)
{
    light_look_t l = {can, 100, false, true};
    uint32_t     next;
    *high   = 0;
    *low    = 255;
    *purple = true;
    for (uint32_t ms = 0; ms < 2000; ms += 10) {
        light_rgb_t c = light_frame(show, l, ms, &next);
        *high         = c.blue > *high ? c.blue : *high;
        *low          = c.blue < *low ? c.blue : *low;
        *purple       = *purple && c.green == 0 && (c.blue == 0 || (c.red > 0 && c.red <= c.blue));
    }
}

static void a_consoles_node_is_purple_and_moves(void)
{
    const light_show_t shows[] = {LIGHT_SHOW_JOINING, LIGHT_SHOW_SEARCHING, LIGHT_SHOW_NO_CONSOLE,
                                  LIGHT_SHOW_CONNECTED, LIGHT_SHOW_PAIRING};
    int                high, low;
    bool               purple;
    for (size_t i = 0; i < sizeof shows / sizeof shows[0]; i++) {
        seen(shows[i], LIGHT_CAN_COLOUR, &high, &low, &purple);
        CHECK(purple && high > 0);
    }
    seen(LIGHT_SHOW_NO_CONSOLE, LIGHT_CAN_DIM, &high, &low, &purple);
    CHECK(low > 0 && high > 4 * low); // a glow, with a flash: never out
    seen(LIGHT_SHOW_CONNECTED, LIGHT_CAN_DIM, &high, &low, &purple);
    CHECK(low == high && low > 0);
    // Starting: it climbs, faster once it's on Wi-Fi.
    uint32_t     next;
    light_look_t dim      = {LIGHT_CAN_DIM, 100, false, true};
    int          drops[2] = {0, 0};
    for (int i = 0; i < 2; i++) {
        int before = 0;
        for (uint32_t ms = 0; ms < 6000; ms += 20) {
            int now = light_frame(shows[i], dim, ms, &next).red;
            drops[i] += now < before ? 1 : 0;
            before = now;
        }
    }
    CHECK(drops[0] == 2 && drops[1] == 9);
    // The switch: in the colour of the mode it switches to.
    light_look_t colour = {LIGHT_CAN_COLOUR, 100, false, true};
    light_rgb_t  c      = light_frame(LIGHT_SHOW_TO_COMPUTER, colour, 1500, &next);
    CHECK(c.blue > 0 && c.red == 0 && c.green == 0);
    colour.console = false;
    c              = light_frame(LIGHT_SHOW_TO_CONSOLE, colour, 1100, &next);
    CHECK(c.blue > 0 && c.red > 0 && c.green == 0);
}

int main(void)
{
    the_fitted_light_is_checked();
    each_state_has_its_colour();
    a_consoles_node_shows_its_phase();
    the_button_s_switch_is_confirmed();
    a_single_colour_light_and_brightness();
    a_consoles_node_is_purple_and_moves();
    return test_harness_summary();
}
