/*
 * Host tests for reset_report.c: the cause of each reset in words, and the
 * one-line report sent as a LOG.
 */

#include <string.h>

#include "reset_report.h"
#include "test_harness.h"

static reset_entry_t entry(uint8_t reason, uint32_t chip, uint8_t planned, uint8_t state,
                           uint8_t flags)
{
    reset_entry_t e;
    memset(&e, 0, sizeof e);
    e.watchdog_reason = reason;
    e.chip_reset      = chip;
    e.planned         = planned;
    e.previous_state  = state;
    e.flags           = flags;
    e.partition       = 1;
    e.version[0]      = 0;
    e.version[1]      = 11;
    e.version[2]      = 15;
    return e;
}

static void test_watchdog_causes(void)
{
    // The 8 s watchdog: armed by the previous boot (state) or its mark.
    reset_entry_t hung = entry(RESET_WATCHDOG_TIMER, RESET_CHIP_POR, 0,
                               RESET_STATE_TRIAL | RESET_STATE_CONFIRMED | RESET_STATE_WATCHDOG, 0);
    CHECK_STR(reset_cause_text(&hung), "watchdog: the node stopped for 8 s");
    CHECK(!reset_expected(&hung));
    reset_entry_t marked = entry(RESET_WATCHDOG_TIMER, 0, 0, 0, RESET_FLAG_OUR_WATCHDOG);
    CHECK_STR(reset_cause_text(&marked), "watchdog: the node stopped for 8 s");

    // A trial that never confirmed: the bootrom's watchdog went back.
    reset_entry_t trial = entry(RESET_WATCHDOG_TIMER, 0, 0, RESET_STATE_TRIAL, 0);
    CHECK_STR(reset_cause_text(&trial),
              "trial ran out (bootrom watchdog): back to the previous firmware");
    CHECK(!reset_expected(&trial));

    reset_entry_t other = entry(RESET_WATCHDOG_TIMER, 0, 0, 0, 0);
    CHECK_STR(reset_cause_text(&other), "watchdog ran out (not armed by this firmware)");
}

static void test_forced_restarts(void)
{
    reset_entry_t update = entry(RESET_WATCHDOG_FORCE, RESET_CHIP_POR, RESET_PLANNED_UPDATE, 0, 0);
    CHECK_STR(reset_cause_text(&update), "restart into new firmware");
    CHECK(reset_expected(&update));
    reset_entry_t console = entry(RESET_WATCHDOG_FORCE, 0, RESET_PLANNED_CONSOLE, 0, 0);
    CHECK_STR(reset_cause_text(&console), "restart from the console");
    reset_entry_t window = entry(RESET_WATCHDOG_FORCE, 0, RESET_PLANNED_WINDOW, 0, 0);
    CHECK_STR(reset_cause_text(&window), "restart from the Nodes page");
    CHECK(reset_expected(&window));
    reset_entry_t unasked = entry(RESET_WATCHDOG_FORCE, 0, RESET_PLANNED_NONE, 0, 0);
    CHECK_STR(reset_cause_text(&unasked),
              "forced restart (bootrom, picotool or a USB reset request)");
    CHECK(!reset_expected(&unasked));
}

static void test_chip_resets(void)
{
    // Without a watchdog reason, CHIP_RESET says it; brown-out wins over POR.
    reset_entry_t por = entry(0, RESET_CHIP_POR, 0, 0, RESET_FLAG_NO_HISTORY);
    CHECK_STR(reset_cause_text(&por), "power on");
    CHECK(reset_expected(&por));
    reset_entry_t bor = entry(0, RESET_CHIP_POR | RESET_CHIP_BOR, 0, 0, 0);
    CHECK_STR(reset_cause_text(&bor), "brown-out: the supply dipped");
    CHECK(!reset_expected(&bor));
    reset_entry_t run = entry(0, RESET_CHIP_RUN_LOW, 0, 0, 0);
    CHECK_STR(reset_cause_text(&run), "RUN pin (reset button)");
    reset_entry_t debug = entry(0, RESET_CHIP_DP_RESET_REQ, 0, 0, 0);
    CHECK_STR(reset_cause_text(&debug), "debugger reset");
    reset_entry_t core = entry(0, RESET_CHIP_HZD_SYS_RESET, 0, 0, 0);
    CHECK_STR(reset_cause_text(&core), "a core asked for a reset (SYSRESETREQ)");
    reset_entry_t none = entry(0, 0, 0, 0, 0);
    CHECK_STR(reset_cause_text(&none), "unknown");
    // An update restarts through rom_reboot() with a delay, which arms the
    // watchdog timer: node B's record after updating to 0.11.18 (reason 1,
    // planned 1, reached trial + confirmed + watchdog + service).
    reset_entry_t delayed = entry(RESET_WATCHDOG_TIMER, 0x00010000, RESET_PLANNED_UPDATE,
                                  RESET_STATE_TRIAL | RESET_STATE_CONFIRMED | RESET_STATE_WATCHDOG |
                                      RESET_STATE_SERVICE,
                                  0);
    CHECK_STR(reset_cause_text(&delayed), "restart into new firmware");
    CHECK(reset_expected(&delayed));
    // With nothing planned, the same timer reset is still a hang.
    reset_entry_t hang = entry(RESET_WATCHDOG_TIMER, 0x00010000, RESET_PLANNED_NONE,
                               RESET_STATE_WATCHDOG, 0);
    CHECK_STR(reset_cause_text(&hang), "watchdog: the node stopped for 8 s");
    CHECK(!reset_expected(&hang));
    // A watchdog reason takes precedence over a stale CHIP_RESET.
    reset_entry_t stale = entry(RESET_WATCHDOG_FORCE, RESET_CHIP_BOR, RESET_PLANNED_UPDATE, 0, 0);
    CHECK_STR(reset_cause_text(&stale), "restart into new firmware");
}

static void test_report_line(void)
{
    reset_entry_t entries[3];
    entries[0] = entry(RESET_WATCHDOG_TIMER, RESET_CHIP_POR, 0,
                       RESET_STATE_TRIAL | RESET_STATE_CONFIRMED | RESET_STATE_WATCHDOG, 0);
    entries[0].uptime_ms = 9400;
    entries[1] = entry(RESET_WATCHDOG_FORCE, RESET_CHIP_POR, RESET_PLANNED_UPDATE, 0,
                       RESET_FLAG_TRIAL);
    entries[1].boot_type = RESET_BOOT_FLASH_UPDATE;
    entries[1].uptime_ms = 1820000;
    entries[2] = entry(0, RESET_CHIP_POR, 0, 0, RESET_FLAG_NO_HISTORY);
    char text[256];
    size_t n = reset_report_format(entries, 3, 7, 1, text, sizeof text);
    CHECK_STR(text, "boot 7 (0.11.15, partition 1, normal boot): watchdog: the node stopped for "
                    "8 s after 9 s; before: restart into new firmware after 1820 s; power on. "
                    "Unexpected resets: 1");
    CHECK(n == strlen(text));

    // A trial boot says so; a boot that never ticked says when.
    entries[1].uptime_ms = 0;
    reset_report_format(&entries[1], 1, 2, 0, text, sizeof text);
    CHECK_STR(text, "boot 2 (0.11.15, partition 1, flash update boot, on trial): restart into new "
                    "firmware in the first second. Unexpected resets: 0");

    // Cut to the buffer, always terminated.
    char small[24];
    n = reset_report_format(entries, 3, 7, 1, small, sizeof small);
    CHECK(n == sizeof small - 1);
    CHECK(strlen(small) == sizeof small - 1);
    reset_report_format(entries, 0, 1, 0, text, sizeof text);
    CHECK_STR(text, "no reset history");
}

int main(void)
{
    RUN_TEST(test_watchdog_causes);
    RUN_TEST(test_forced_restarts);
    RUN_TEST(test_chip_resets);
    RUN_TEST(test_report_line);
    return test_harness_summary();
}
