/*
 * Rate-limited HID report logging. See report_log.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "report_log.h"

#include <inttypes.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "pico/time.h"
#include "report_stats.h"

// =============================================================================
// Constants
// =============================================================================

enum {
#if BLUETEETH_ESP32
    REPORT_LOG_MAX_SOURCES = 10,  // as below; the ESP32's static RAM is full
#else
    REPORT_LOG_MAX_SOURCES = 12,  // up to 8 devices, with room for reconnects
#endif
    REPORT_LOG_INTERVAL_MS = 500, // at most two lines a second per device
    REPORT_LOG_MAX_BYTES   = 24,  // bytes shown per sampled report
    REPORT_LOG_MAX_LINE    = 160, // the text before them, and three characters each
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool           used;
    const char    *transport;
    uint16_t       id;
    uint32_t       count;
    uint32_t       last_print_ms;
    report_stats_t stats;
} report_log_source_t;

static report_log_source_t report_log_sources[REPORT_LOG_MAX_SOURCES];
static bool                report_log_printing; // off until the console asks

// =============================================================================
// Helpers
// =============================================================================

static report_log_source_t *report_log_find(const char *transport, uint16_t id, bool create)
{
    report_log_source_t *free_slot = NULL;
    for (int i = 0; i < REPORT_LOG_MAX_SOURCES; i++) {
        report_log_source_t *source = &report_log_sources[i];
        if (source->used && source->id == id && strcmp(source->transport, transport) == 0) {
            return source;
        }
        if (!source->used && free_slot == NULL) {
            free_slot = source;
        }
    }
    if (!create || free_slot == NULL) {
        return NULL;
    }
    memset(free_slot, 0, sizeof *free_slot);
    free_slot->used      = true;
    free_slot->transport = transport;
    free_slot->id        = id;
    return free_slot;
}

static void report_log_print_source_stats(const report_log_source_t *source)
{
    report_stats_summary_t s;
    report_stats_summarize(&source->stats, &s);
    if (s.streaming_gaps == 0) {
        printf("[stats] %-7s id %u: %" PRIu32 " reports, no streaming yet\n", source->transport,
               (unsigned)source->id, s.reports);
        return;
    }
    // Rate while streaming = 1 / mean gap, in reports per second.
    uint32_t rate = 1000000u / s.mean_us;
    printf("[stats] %-7s id %u: %" PRIu32 " reports, %" PRIu32 " streaming gaps, %" PRIu32
           " idle; %" PRIu32 "/s, mean %" PRIu32 ".%" PRIu32 " ms, jitter %" PRIu32 ".%" PRIu32
           " ms, p99 %" PRIu32 " ms, max %" PRIu32 ".%" PRIu32 " ms\n",
           source->transport, (unsigned)source->id, s.reports, s.streaming_gaps, s.idle_gaps, rate,
           s.mean_us / 1000, (s.mean_us % 1000) / 100, s.stddev_us / 1000,
           (s.stddev_us % 1000) / 100, s.p99_us / 1000, s.max_us / 1000, (s.max_us % 1000) / 100);
}

// =============================================================================
// Public API
// =============================================================================

void report_log_report(const char *transport, uint16_t id, const uint8_t *report, uint16_t len)
{
    // Timestamp first, before any printing, so the stats see arrival time.
    uint32_t now_us = time_us_32();

    report_log_source_t *source = report_log_find(transport, id, true);
    if (source == NULL) {
        return;
    }
    source->count++;
    report_stats_add(&source->stats, now_us);
    if (!report_log_printing) {
        return;
    }

    uint32_t now = btstack_run_loop_get_time_ms();
    if (source->count > 1 && now - source->last_print_ms < REPORT_LOG_INTERVAL_MS) {
        return;
    }
    source->last_print_ms = now;

    // What a device sends holds what is typed on it: only to the console's
    // screen, never through printf, whose output some nodes put in a log.
    char line[REPORT_LOG_MAX_LINE];
    int  used = snprintf(line, sizeof line, "[hid %s %u] report %" PRIu32 ", %u bytes:", transport,
                         (unsigned)id, source->count, (unsigned)len);
    uint16_t shown = len < REPORT_LOG_MAX_BYTES ? len : REPORT_LOG_MAX_BYTES;
    for (uint16_t i = 0; i < shown; i++) {
        used += snprintf(line + used, sizeof line - (size_t)used, " %02x", report[i]);
    }
    snprintf(line + used, sizeof line - (size_t)used, "%s", shown < len ? " ..." : "");
    report_log_to_screen(line);
    memset(line, 0, sizeof line);
}

void report_log_private(const char *format, ...)
{
    char    line[REPORT_LOG_MAX_LINE];
    va_list arguments;
    va_start(arguments, format);
    vsnprintf(line, sizeof line, format, arguments);
    va_end(arguments);
    report_log_to_screen(line);
    memset(line, 0, sizeof line);
}

#if !BLUETEETH_ESP32 && !BLUETEETH_PC
// The Pico's printouts go to its console and nowhere else.
void report_log_to_screen(const char *line)
{
    printf("%s\n", line);
}
#endif

void report_log_forget(const char *transport, uint16_t id)
{
    report_log_source_t *source = report_log_find(transport, id, false);
    if (source != NULL) {
        printf("[stats] final, as it disconnected:\n");
        report_log_print_source_stats(source);
        source->used = false;
    }
}

void report_log_set_printing(bool enabled)
{
    report_log_printing = enabled;
}

void report_log_print_stats(void)
{
    int count = 0;
    for (int i = 0; i < REPORT_LOG_MAX_SOURCES; i++) {
        if (report_log_sources[i].used) {
            report_log_print_source_stats(&report_log_sources[i]);
            count++;
        }
    }
    if (count == 0) {
        printf("[stats] no devices have sent reports\n");
    }
}

void report_log_reset_stats(void)
{
    for (int i = 0; i < REPORT_LOG_MAX_SOURCES; i++) {
        report_stats_reset(&report_log_sources[i].stats);
        report_log_sources[i].count = 0;
    }
    printf("[stats] reset\n");
}
