/*
 * Timing statistics for one device's input reports, for the M3 capacity test
 * (plan §7, M3): how often reports arrive and how evenly.
 *
 * Devices only send reports when something changes, so a gap between
 * reports is either "streaming" (the device is in use; the gap reflects the
 * radio schedule) or "idle" (nothing happened). Gaps shorter than
 * REPORT_STATS_IDLE_US count as streaming and feed the rate and jitter
 * figures; longer ones are only counted.
 *
 * Pure module: no SDK headers, timestamps are passed in, so it is unit
 * tested on the host.
 */

#ifndef REPORT_STATS_H
#define REPORT_STATS_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    REPORT_STATS_IDLE_US     = 100000, // gaps from here up count as idle
    REPORT_STATS_BUCKET_US   = 1000,   // histogram resolution, for percentiles
    REPORT_STATS_NUM_BUCKETS = REPORT_STATS_IDLE_US / REPORT_STATS_BUCKET_US,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint32_t reports;
    bool     has_last;
    uint32_t last_us;

    uint32_t streaming_gaps;
    uint64_t streaming_sum_us;
    uint64_t streaming_sum_sq_us; // for the standard deviation
    uint32_t streaming_max_us;
    uint32_t idle_gaps;
    uint32_t histogram[REPORT_STATS_NUM_BUCKETS];
} report_stats_t;

typedef struct {
    uint32_t reports;
    uint32_t streaming_gaps;
    uint32_t idle_gaps;
    uint32_t mean_us;   // mean streaming gap; 0 if none
    uint32_t stddev_us; // jitter: standard deviation of streaming gaps
    uint32_t p99_us;    // 99th percentile gap, to histogram resolution
    uint32_t max_us;    // longest streaming gap
} report_stats_summary_t;

// =============================================================================
// Public API
// =============================================================================

void report_stats_reset(report_stats_t *stats);

// Records one report received at `now_us` (a free-running microsecond clock;
// wrap-around is handled).
void report_stats_add(report_stats_t *stats, uint32_t now_us);

void report_stats_summarize(const report_stats_t *stats, report_stats_summary_t *out);

#endif // REPORT_STATS_H
