/*
 * Unit tests for console_kinds (src/console_kinds.c): what each kind of
 * controller tells its console, and what it takes from one.
 */

#include <stdint.h>
#include <string.h>

#include "console_kinds.h"
#include "test_harness.h"

static pro_pad_state_t states[CONSOLE_KINDS_PADS];
static uint8_t         report[CONSOLE_KINDS_REPORT_SIZE];
static console_wants_t wants[CONSOLE_KINDS_PADS];

static size_t make(uint8_t kind, uint8_t index, uint8_t used)
{
    return console_kinds_report(kind, index, states, used, report);
}

static void nothing_held(void)
{
    for (size_t i = 0; i < CONSOLE_KINDS_PADS; i++) {
        states[i] = PRO_PAD_NEUTRAL;
    }
    memset(wants, 0, sizeof wants);
}

static void a_setting_comes_back_as_it_was_and_a_wrong_one_is_refused(void)
{
    uint8_t         value[CONSOLE_KINDS_VALUE_SIZE];
    console_kinds_t kinds;
    console_kinds_write(&CONSOLE_KINDS_DEFAULT, value);
    CHECK((value[0]) == (CONSOLE_KIND_PRO));
    CHECK((value[1]) == (4));
    CHECK((value[4]) == (0xEB));
    CHECK(console_kinds_read(value, sizeof value, &kinds));
    CHECK(memcmp(&kinds, &CONSOLE_KINDS_DEFAULT, sizeof kinds) == 0);
    CHECK(!console_kinds_read(value, sizeof value - 1, &kinds));
    value[1] = 0;
    CHECK(!console_kinds_read(value, sizeof value, &kinds));
    value[1] = 5;
    CHECK(!console_kinds_read(value, sizeof value, &kinds));
    value[0] = CONSOLE_KIND_DUALSHOCK3;
    value[1] = 2; // one to a plug
    CHECK(!console_kinds_read(value, sizeof value, &kinds));
    value[1] = 1;
    CHECK(console_kinds_read(value, sizeof value, &kinds));
    value[0] = CONSOLE_KINDS;
    CHECK(!console_kinds_read(value, sizeof value, &kinds));
}

static void an_xbox_360_controller(void)
{
    nothing_held();
    states[2].buttons     = PRO_PAD_B | PRO_PAD_UP | PRO_PAD_HOME | PRO_PAD_CAPTURE | PRO_PAD_ZL;
    states[2].left_x      = PRO_PAD_STICK_CENTRE + PRO_PAD_STICK_REACH;
    states[2].left_y      = PRO_PAD_STICK_CENTRE - PRO_PAD_STICK_REACH;
    states[2].triggers[0] = 200;
    states[2].triggers[1] = 40;
    CHECK((make(CONSOLE_KIND_XBOX360, 2, 0xF)) == (20));
    const uint8_t expected[] = {0x00, 0x14, 0x01, 0x14, 200, 40, 0xFF, 0x7F, 0x01, 0x80, 0, 0};
    CHECK(memcmp(report, expected, sizeof expected) == 0);
    // A press that waited its turn is shown, whatever the trigger does now.
    states[2].triggers[0] = 0;
    make(CONSOLE_KIND_XBOX360, 2, 0xF);
    CHECK((report[4]) == (255));

    const uint8_t rumble[] = {0x00, 0x08, 0x00, 0x40, 0x20, 0, 0, 0}, ring[] = {0x01, 0x03, 0x07};
    console_kinds_output(CONSOLE_KIND_XBOX360, 1, rumble, sizeof rumble, false, wants);
    console_kinds_output(CONSOLE_KIND_XBOX360, 1, ring, sizeof ring, false, wants);
    CHECK((wants[1].strong) == (0x40));
    CHECK((wants[1].weak) == (0x20));
    CHECK((wants[1].player) == (2));
    CHECK((wants[0].strong) == (0));
}

static void a_dualshock_3(void)
{
    nothing_held();
    CHECK((make(CONSOLE_KIND_DUALSHOCK3, 0, 1)) == (49));
    CHECK((report[6]) == (0x80));
    CHECK((report[7]) == (0x80));
    CHECK((report[41] << 8 | report[42]) == (511));
    CHECK((report[43] << 8 | report[44]) == (511));
    CHECK((report[45] << 8 | report[46]) == (511 - 113)); // flat: 1 g up, the wrong way round
    states[0].buttons = PRO_PAD_B | PRO_PAD_L | PRO_PAD_PLUS | PRO_PAD_LEFT | PRO_PAD_HOME;
    states[0].left_y  = PRO_PAD_STICK_CENTRE + PRO_PAD_STICK_REACH;
    states[0].triggers[1] = 90;
    make(CONSOLE_KIND_DUALSHOCK3, 0, 1);
    CHECK((report[2]) == (0x88)); // start, left
    CHECK((report[3]) == (0x46)); // cross, L1, R2
    CHECK((report[4]) == (1));
    CHECK((report[7]) == (1));     // up is the smaller
    CHECK((report[17]) == (0xFF)); // left, pressed hard
    CHECK((report[19]) == (90));
    CHECK((report[24]) == (0xFF));

    // Without its ID by a control request, with it from the endpoint.
    uint8_t out[49] = {0x01, 0x01, 0xFF, 0x01, 0xFF, 0x80, 0, 0, 0, 0, 0x04};
    console_kinds_output(CONSOLE_KIND_DUALSHOCK3, 0, out, sizeof out, false, wants);
    CHECK((wants[0].weak) == (0xFF));
    CHECK((wants[0].strong) == (0x80));
    CHECK((wants[0].player) == (2));
    memset(wants, 0, sizeof wants);
    console_kinds_output(CONSOLE_KIND_DUALSHOCK3, 0, &out[1], 35, true, wants);
    CHECK((wants[0].strong) == (0x80));
    CHECK((wants[0].player) == (2));
    console_kinds_output(CONSOLE_KIND_DUALSHOCK3, 0, out, 5, false, wants); // too short
    CHECK((wants[0].strong) == (0x80));
}

static void a_gamecube_adapter_shows_only_who_there_is(void)
{
    nothing_held();
    states[1].buttons     = PRO_PAD_B | PRO_PAD_X | PRO_PAD_PLUS | PRO_PAD_R | PRO_PAD_ZR;
    states[1].left_x      = PRO_PAD_STICK_CENTRE - PRO_PAD_STICK_REACH;
    states[1].triggers[1] = 255;
    CHECK((make(CONSOLE_KIND_GAMECUBE, 0, 0x2)) == (37));
    CHECK((report[0]) == (0x21));
    CHECK((report[1]) == (0)); // nobody
    const uint8_t expected[] = {0x14, 0x09, 0x07, 0x80 - 105, 0x80, 0x80, 0x80, 0, 255};
    CHECK(memcmp(&report[10], expected, sizeof expected) == 0);

    const uint8_t rumble[] = {0x11, 0, 1, 0, 2}, start[] = {0x13};
    wants[3].strong = 0xFF;
    console_kinds_output(CONSOLE_KIND_GAMECUBE, 0, rumble, sizeof rumble, false, wants);
    console_kinds_output(CONSOLE_KIND_GAMECUBE, 0, start, sizeof start, false, wants);
    CHECK((wants[1].strong) == (0xFF));
    CHECK((wants[3].strong) == (0));
}

static void an_original_xbox_controller(void)
{
    nothing_held();
    states[0].buttons     = PRO_PAD_B | PRO_PAD_R | PRO_PAD_MINUS;
    states[0].triggers[0] = 17;
    CHECK((make(CONSOLE_KIND_XBOX, 0, 1)) == (20));
    const uint8_t expected[] = {0, 20, 0x20, 0, 0xFF, 0, 0, 0, 0xFF, 0, 17, 0};
    CHECK(memcmp(report, expected, sizeof expected) == 0);
    const uint8_t rumble[] = {0, 6, 0x11, 0x22, 0x33, 0x44};
    console_kinds_output(CONSOLE_KIND_XBOX, 0, rumble, sizeof rumble, true, wants);
    CHECK((wants[0].strong) == (0x22));
    CHECK((wants[0].weak) == (0x44));
}

static void a_playstation_classic_controller(void)
{
    nothing_held();
    CHECK((make(CONSOLE_KIND_PS_CLASSIC, 0, 1)) == (2));
    CHECK((report[0] | report[1] << 8) == (0x1400)); // the D-pad's middle
    states[0].buttons = PRO_PAD_UP | PRO_PAD_RIGHT | PRO_PAD_B | PRO_PAD_PLUS;
    make(CONSOLE_KIND_PS_CLASSIC, 0, 1);
    CHECK((report[0] | report[1] << 8) == (0x0800 | 0x0004 | 0x0100));
}

int main(void)
{
    RUN_TEST(a_setting_comes_back_as_it_was_and_a_wrong_one_is_refused);
    RUN_TEST(an_xbox_360_controller);
    RUN_TEST(a_dualshock_3);
    RUN_TEST(a_gamecube_adapter_shows_only_who_there_is);
    RUN_TEST(an_original_xbox_controller);
    RUN_TEST(a_playstation_classic_controller);
    return test_harness_summary();
}
