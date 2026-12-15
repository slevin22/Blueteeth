/*
 * Unit tests for report_stats: the timing figures the M3 capacity test
 * relies on.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdint.h>

#include "report_stats.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

static report_stats_summary_t summarize(const report_stats_t *stats)
{
    report_stats_summary_t summary;
    report_stats_summarize(stats, &summary);
    return summary;
}

// =============================================================================
// Tests
// =============================================================================

static void empty_stats_are_zero(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.reports == 0);
    CHECK(s.mean_us == 0);
    CHECK(s.stddev_us == 0);

    report_stats_add(&stats, 5000);
    s = summarize(&stats);
    CHECK(s.reports == 1);
    CHECK(s.streaming_gaps == 0);
    CHECK(s.mean_us == 0);
}

static void steady_stream_has_no_jitter(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    for (uint32_t i = 0; i <= 100; i++) {
        report_stats_add(&stats, 1000000 + i * 7500); // 7.5 ms, a BLE interval
    }
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.reports == 101);
    CHECK(s.streaming_gaps == 100);
    CHECK(s.idle_gaps == 0);
    CHECK(s.mean_us == 7500);
    CHECK(s.stddev_us == 0);
    CHECK(s.max_us == 7500);
    CHECK(s.p99_us == 8000); // bucket 7..8 ms
}

static void alternating_gaps_give_expected_jitter(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    uint32_t now = 0;
    report_stats_add(&stats, now);
    for (int i = 0; i < 50; i++) {
        now += 5000;
        report_stats_add(&stats, now);
        now += 15000;
        report_stats_add(&stats, now);
    }
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.mean_us == 10000);
    CHECK(s.stddev_us == 5000);
    CHECK(s.max_us == 15000);
    CHECK(s.p99_us == 16000);
}

static void idle_gaps_are_excluded(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    report_stats_add(&stats, 0);
    report_stats_add(&stats, 10000);
    report_stats_add(&stats, 2000000); // idle: user stopped for 2 s
    report_stats_add(&stats, 2010000);
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.streaming_gaps == 2);
    CHECK(s.idle_gaps == 1);
    CHECK(s.mean_us == 10000);
    CHECK(s.max_us == 10000);

    report_stats_add(&stats, 2010000 + REPORT_STATS_IDLE_US); // exactly the limit
    s = summarize(&stats);
    CHECK(s.idle_gaps == 2);
}

static void clock_wrap_is_handled(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    report_stats_add(&stats, UINT32_MAX - 4999);
    report_stats_add(&stats, 5000); // 10 ms later, after the wrap
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.streaming_gaps == 1);
    CHECK(s.mean_us == 10000);
}

static void long_runs_do_not_overflow(void)
{
    report_stats_t stats;
    report_stats_reset(&stats);
    uint32_t now = 0;
    // A day of reports at the largest streaming gap.
    for (uint32_t i = 0; i < 900000; i++) {
        report_stats_add(&stats, now);
        now += REPORT_STATS_IDLE_US - 1;
    }
    report_stats_summary_t s = summarize(&stats);
    CHECK(s.mean_us == REPORT_STATS_IDLE_US - 1);
    CHECK(s.stddev_us == 0);
    CHECK(s.p99_us == REPORT_STATS_IDLE_US);
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    RUN_TEST(empty_stats_are_zero);
    RUN_TEST(steady_stream_has_no_jitter);
    RUN_TEST(alternating_gaps_give_expected_jitter);
    RUN_TEST(idle_gaps_are_excluded);
    RUN_TEST(clock_wrap_is_handled);
    RUN_TEST(long_runs_do_not_overflow);
    return test_harness_summary();
}
