/*
 * Tests for report_log.c: what a device sends is shown only when the console
 * asked, and only on its screen. BTstack and the Pico SDK are stand-ins
 * (stubs/).
 */

#include "report_log.h"

#include <stdint.h>

#include "test_harness.h"

// =============================================================================
// Stand-ins
// =============================================================================

static uint32_t test_now_ms;
static char     test_screen[256];
static int      test_lines;

uint32_t btstack_run_loop_get_time_ms(void)
{
    return test_now_ms;
}

uint32_t time_us_32(void)
{
    return test_now_ms * 1000;
}

void report_log_to_screen(const char *line)
{
    snprintf(test_screen, sizeof test_screen, "%s", line);
    test_lines++;
}

static void test_reset(void)
{
    test_lines     = 0;
    test_screen[0] = '\0';
    test_now_ms += 1000;
    report_log_reset_stats();
}

// =============================================================================
// Tests
// =============================================================================

static const uint8_t KEYS[] = {0x01, 0x00, 0x00, 0x04, 0x05};

static void test_shows_no_report_bytes_unless_asked(void)
{
    test_reset();
    report_log_report("le", 3, KEYS, sizeof KEYS);
    CHECK(test_lines == 0);
}

static void test_shows_sampled_bytes_on_the_screen_once_asked(void)
{
    test_reset();
    report_log_set_printing(true);
    report_log_report("le", 3, KEYS, sizeof KEYS);
    report_log_report("le", 3, KEYS, sizeof KEYS); // within the sampling interval
    CHECK(test_lines == 1);
    CHECK_STR(test_screen, "[hid le 3] report 1, 5 bytes: 01 00 00 04 05");
    report_log_set_printing(false);
}

static void test_cuts_long_reports(void)
{
    uint8_t report[64];
    memset(report, 0xAB, sizeof report);
    test_reset();
    report_log_set_printing(true);
    report_log_report("classic", 65535, report, sizeof report);
    CHECK(strlen(test_screen) == strlen("[hid classic 65535] report 1, 64 bytes:") + 24 * 3 + 4);
    CHECK(strcmp(test_screen + strlen(test_screen) - 7, " ab ...") == 0);
    report_log_set_printing(false);
}

static void test_stops_when_turned_off(void)
{
    test_reset();
    report_log_set_printing(true);
    report_log_set_printing(false);
    report_log_report("le", 3, KEYS, sizeof KEYS);
    CHECK(test_lines == 0);
}

// Passkeys and Wi-Fi names go the same way: to the screen, never to printf.
static void test_private_lines_go_to_the_screen_only(void)
{
    test_reset();
    report_log_private("type %06d on the keyboard", 1234);
    CHECK(test_lines == 1);
    CHECK_STR(test_screen, "type 001234 on the keyboard");
}

int main(void)
{
    RUN_TEST(test_shows_no_report_bytes_unless_asked);
    RUN_TEST(test_shows_sampled_bytes_on_the_screen_once_asked);
    RUN_TEST(test_cuts_long_reports);
    RUN_TEST(test_stops_when_turned_off);
    RUN_TEST(test_private_lines_go_to_the_screen_only);
    return test_harness_summary();
}
