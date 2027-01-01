/*
 * The wired Pro Controller's protocol (src/pro_pad.c): what a console asks
 * when one is plugged in, and the reports it reads.
 */

#include "pro_pad.h"
#include "test_harness.h"

static const uint8_t ADDRESS[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};
static const uint8_t COLOUR[3]  = {0x11, 0x22, 0x33};

static pro_pad_t pad;
static uint8_t   report[PRO_PAD_REPORT_SIZE];

static void subcommand(uint8_t sub, const uint8_t *args, size_t length)
{
    uint8_t out[PRO_PAD_REPORT_SIZE] = {0x01};
    out[10]                          = sub;
    memcpy(&out[11], args, length);
    pro_pad_on_output(&pad, out, sizeof out);
}

static void usb_command(uint8_t command)
{
    uint8_t out[2] = {0x80, command};
    pro_pad_on_output(&pad, out, sizeof out);
}

static void test_plugging_in(void)
{
    static const uint8_t STATUS[10] = {0x81, 0x01, 0x00, 0x03, 0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28};
    pro_pad_init(&pad, ADDRESS, COLOUR);
    CHECK(!pro_pad_next_report(&pad, 0, report)); // silent until asked

    usb_command(0x01);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(memcmp(report, STATUS, sizeof STATUS) == 0);
    usb_command(0x02);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[0] == 0x81 && report[1] == 0x02);
    CHECK(!pro_pad_next_report(&pad, 0, report));

    usb_command(0x04); // no answer: input from now on
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[0] == 0x30);
    pro_pad_reset(&pad);
    CHECK(!pro_pad_next_report(&pad, 0, report));
}

static void test_subcommands(void)
{
    static const uint8_t LIGHTS[1] = {0x03};
    // The sticks' calibration, and the grips' colours with an erased byte after.
    static const uint8_t READ_STICKS[5] = {0x3D, 0x60, 0, 0, 0x12};
    static const uint8_t READ_GRIPS[5]  = {0x56, 0x60, 0, 0, 0x07};
    static const uint8_t READ_FAR[5]    = {0xFE, 0xFF, 0xFF, 0xFF, 0xFF};
    static const uint8_t RIGHT[9]       = {0x00, 0x08, 0x80, 0x00, 0x06, 0x60, 0x00, 0x06, 0x60};
    static const uint8_t GRIPS[7]       = {0x11, 0x22, 0x33, 0x11, 0x22, 0x33, 0xFF};
    pro_pad_init(&pad, ADDRESS, COLOUR);

    subcommand(0x02, NULL, 0);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[0] == 0x21 && report[13] == 0x82 && report[14] == 0x02 && report[17] == 0x03);
    CHECK(memcmp(&report[19], ADDRESS, 6) == 0);

    subcommand(0x30, LIGHTS, 1);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[13] == 0x80 && report[14] == 0x30 && pad.lights == 0x03);

    subcommand(0x10, READ_STICKS, 5);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[13] == 0x90 && memcmp(&report[15], READ_STICKS, 5) == 0);
    CHECK(memcmp(&report[29], RIGHT, sizeof RIGHT) == 0);
    subcommand(0x10, READ_GRIPS, 5);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(memcmp(&report[20], GRIPS, sizeof GRIPS) == 0);
    subcommand(0x10, READ_FAR, 5); // more than one answer holds
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[19] == 0x1D);
}

static void test_controls(void)
{
    pro_pad_state_t state = PRO_PAD_NEUTRAL;
    pro_pad_init(&pad, ADDRESS, COLOUR);
    usb_command(0x04);
    CHECK(pro_pad_next_report(&pad, 50, report));
    static const uint8_t REST[11] = {10,   0x81, 0x00, 0x80, 0x00, 0x00,
                                     0x08, 0x80, 0x00, 0x08, 0x80};
    CHECK(memcmp(&report[1], REST, sizeof REST) == 0);

    state.buttons = PRO_PAD_A | PRO_PAD_R | PRO_PAD_HOME | PRO_PAD_UP | PRO_PAD_L;
    state.left_x  = 0xE12;
    state.left_y  = 0x234;
    pro_pad_reset(&pad);
    pad.state = state;
    usb_command(0x04);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[3] == 0x48 && report[4] == 0x90 && report[5] == 0x42);
    CHECK(report[6] == 0x12 && report[7] == 0x4E && report[8] == 0x23);
}

static void test_motion_goes_three_times_once_asked_for(void)
{
    static const uint8_t ON[1]      = {0x01};
    static const uint8_t FLAT[12]   = {0, 0, 0, 0, 0x00, 0x10};
    static const uint8_t MOVING[12] = {1, 0, 0xFE, 0xFF, 3, 0, 4, 0, 5, 0, 0x00, 0x80};
    static const uint8_t NONE[36]   = {0};
    pro_pad_init(&pad, ADDRESS, COLOUR);
    usb_command(0x04);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(memcmp(&report[13], NONE, sizeof NONE) == 0);
    subcommand(0x40, ON, 1);
    CHECK(pro_pad_next_report(&pad, 0, report) && report[0] == 0x21);
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(memcmp(&report[13], FLAT, sizeof FLAT) == 0);
    pad.state.accel[0] = 1;
    pad.state.accel[1] = -2;
    pad.state.accel[2] = 3;
    pad.state.gyro[0]  = 4;
    pad.state.gyro[1]  = 5;
    pad.state.gyro[2]  = INT16_MIN;
    CHECK(pro_pad_next_report(&pad, 0, report));
    for (size_t at = 13; at < 49; at += sizeof MOVING) {
        CHECK(memcmp(&report[at], MOVING, sizeof MOVING) == 0);
    }
}

static void test_rumble_comes_in_both_reports(void)
{
    static const uint8_t FULL[8] = {0x00, 0xFF, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40};
    uint8_t              out[PRO_PAD_REPORT_SIZE] = {0x10};
    uint8_t              read[PRO_RUMBLE_SIZE];
    pro_pad_init(&pad, ADDRESS, COLOUR);
    memcpy(&out[2], FULL, sizeof FULL);
    pro_pad_on_output(&pad, out, 9); // cut short
    CHECK(!pro_rumble_read(&pad.rumble, read));
    pro_pad_on_output(&pad, out, 10);
    CHECK(pro_rumble_read(&pad.rumble, read) && memcmp(read, FULL, sizeof FULL) == 0);
    pro_pad_reset(&pad);
    CHECK(!pro_rumble_read(&pad.rumble, read));
    out[0]  = 0x01;
    out[10] = 0x30;
    pro_pad_on_output(&pad, out, sizeof out);
    CHECK(pro_rumble_read(&pad.rumble, read));
}

static void test_malformed(void)
{
    uint8_t out[PRO_PAD_REPORT_SIZE + 1] = {0x01};
    pro_pad_init(&pad, ADDRESS, COLOUR);
    pro_pad_on_output(&pad, out, 0);
    pro_pad_on_output(&pad, out, 10); // no subcommand in it
    pro_pad_on_output(&pad, out, sizeof out);
    CHECK(pad.reply_count == 0);
    for (int i = 0; i < 2 * PRO_PAD_REPLIES; i++) {
        usb_command(0x02); // nobody reads the answers
    }
    CHECK(pad.reply_count == PRO_PAD_REPLIES);
}

static void test_over_bluetooth(void)
{
    pro_pad_init(&pad, ADDRESS, COLOUR);
    pad.wireless = true;
    subcommand(0x04, NULL, 0); // how long L and R were held
    CHECK(pro_pad_next_report(&pad, 0, report));
    CHECK(report[13] == 0x83 && report[15] == 0x2C && report[16] == 0x01 && report[17] == 0x2C);
    CHECK(report[2] == 0x80 && (report[4] & 0x80) == 0); // on its battery, in no cable
}

int main(void)
{
    RUN_TEST(test_plugging_in);
    RUN_TEST(test_subcommands);
    RUN_TEST(test_controls);
    RUN_TEST(test_motion_goes_three_times_once_asked_for);
    RUN_TEST(test_rumble_comes_in_both_reports);
    RUN_TEST(test_over_bluetooth);
    RUN_TEST(test_malformed);
    return test_harness_summary();
}
