/*
 * Rate-limited HID report logging. See report_log.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "report_log.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    REPORT_LOG_MAX_SOURCES = 8,   // up to 5 devices, with room for reconnects
    REPORT_LOG_INTERVAL_MS = 500, // at most two lines a second per device
    REPORT_LOG_MAX_BYTES   = 24,  // bytes shown per sampled report
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool        used;
    const char *transport;
    uint16_t    id;
    uint32_t    count;
    uint32_t    last_print_ms;
} report_log_source_t;

static report_log_source_t report_log_sources[REPORT_LOG_MAX_SOURCES];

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

// =============================================================================
// Public API
// =============================================================================

void report_log_report(const char *transport, uint16_t id, const uint8_t *report, uint16_t len)
{
    report_log_source_t *source = report_log_find(transport, id, true);
    if (source == NULL) {
        return;
    }
    source->count++;

    uint32_t now = btstack_run_loop_get_time_ms();
    if (source->count > 1 && now - source->last_print_ms < REPORT_LOG_INTERVAL_MS) {
        return;
    }
    source->last_print_ms = now;

    printf("[hid %s %u] report %" PRIu32 ", %u bytes:", transport, (unsigned)id, source->count,
           (unsigned)len);
    uint16_t shown = len < REPORT_LOG_MAX_BYTES ? len : REPORT_LOG_MAX_BYTES;
    for (uint16_t i = 0; i < shown; i++) {
        printf(" %02x", report[i]);
    }
    printf("%s\n", shown < len ? " ..." : "");
}

void report_log_forget(const char *transport, uint16_t id)
{
    report_log_source_t *source = report_log_find(transport, id, false);
    if (source != NULL) {
        source->used = false;
    }
}
