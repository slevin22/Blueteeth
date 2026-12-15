/*
 * Report timing statistics. See report_stats.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "report_stats.h"

#include <string.h>

// =============================================================================
// Helpers
// =============================================================================

// Integer square root (floor), so the module needs no libm.
static uint32_t report_stats_isqrt(uint64_t value)
{
    uint64_t result = 0;
    uint64_t bit    = (uint64_t)1 << 62;
    while (bit > value) {
        bit >>= 2;
    }
    while (bit != 0) {
        if (value >= result + bit) {
            value -= result + bit;
            result = (result >> 1) + bit;
        } else {
            result >>= 1;
        }
        bit >>= 2;
    }
    return (uint32_t)result;
}

static uint32_t report_stats_percentile(const report_stats_t *stats, uint32_t percent)
{
    // Smallest bucket upper bound that covers `percent` of streaming gaps.
    uint64_t needed = ((uint64_t)stats->streaming_gaps * percent + 99) / 100;
    uint64_t seen   = 0;
    for (uint32_t i = 0; i < REPORT_STATS_NUM_BUCKETS; i++) {
        seen += stats->histogram[i];
        if (seen >= needed) {
            return (i + 1) * REPORT_STATS_BUCKET_US;
        }
    }
    return REPORT_STATS_IDLE_US;
}

// =============================================================================
// Public API
// =============================================================================

void report_stats_reset(report_stats_t *stats)
{
    memset(stats, 0, sizeof *stats);
}

void report_stats_add(report_stats_t *stats, uint32_t now_us)
{
    stats->reports++;
    if (!stats->has_last) {
        stats->has_last = true;
        stats->last_us  = now_us;
        return;
    }

    uint32_t gap   = now_us - stats->last_us; // unsigned: correct across wrap
    stats->last_us = now_us;

    if (gap >= REPORT_STATS_IDLE_US) {
        stats->idle_gaps++;
        return;
    }
    stats->streaming_gaps++;
    stats->streaming_sum_us += gap;
    stats->streaming_sum_sq_us += (uint64_t)gap * gap;
    if (gap > stats->streaming_max_us) {
        stats->streaming_max_us = gap;
    }
    stats->histogram[gap / REPORT_STATS_BUCKET_US]++;
}

void report_stats_summarize(const report_stats_t *stats, report_stats_summary_t *out)
{
    memset(out, 0, sizeof *out);
    out->reports        = stats->reports;
    out->streaming_gaps = stats->streaming_gaps;
    out->idle_gaps      = stats->idle_gaps;
    if (stats->streaming_gaps == 0) {
        return;
    }

    uint64_t n    = stats->streaming_gaps;
    uint64_t mean = stats->streaming_sum_us / n;
    // Variance = E[x^2] - mean^2, floored at 0 against rounding.
    uint64_t mean_sq  = stats->streaming_sum_sq_us / n;
    uint64_t variance = mean_sq > mean * mean ? mean_sq - mean * mean : 0;

    out->mean_us   = (uint32_t)mean;
    out->stddev_us = report_stats_isqrt(variance);
    out->p99_us    = report_stats_percentile(stats, 99);
    out->max_us    = stats->streaming_max_us;
}
