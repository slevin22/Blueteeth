/*
 * Reports waiting for one Bluetooth LE device. See out_queue.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "out_queue.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum { AT_TYPE = 0, AT_ID = 1, AT_LENGTH = 2 }; // in OUT_QUEUE_FIXED

// =============================================================================
// Public API
// =============================================================================

void out_queue_init(out_queue_t *queue)
{
    queue->used    = 0;
    queue->last    = 0;
    queue->sending = false;
}

bool out_queue_put(out_queue_t *queue, const out_report_t *report, bool newest_only)
{
    uint16_t       at       = queue->used;
    const uint8_t *last     = &queue->data[queue->last];
    bool           waiting  = queue->used > 0 && !(queue->sending && queue->last == 0);
    bool           the_same = waiting && last[AT_TYPE] == report->type && last[AT_ID] == report->id;
    if (newest_only && the_same) {
        at = queue->last;
    }
    if ((size_t)at + OUT_QUEUE_FIXED + report->length > sizeof queue->data) {
        return false;
    }
    uint8_t *entry   = &queue->data[at];
    entry[AT_TYPE]   = report->type;
    entry[AT_ID]     = report->id;
    entry[AT_LENGTH] = report->length;
    memcpy(&entry[OUT_QUEUE_FIXED], report->data, report->length);
    queue->last = at;
    queue->used = (uint16_t)(at + OUT_QUEUE_FIXED + report->length);
    return true;
}

bool out_queue_next(const out_queue_t *queue, out_report_t *report)
{
    if (queue->used == 0 || queue->sending) {
        return false;
    }
    report->type   = queue->data[AT_TYPE];
    report->id     = queue->data[AT_ID];
    report->length = queue->data[AT_LENGTH];
    report->data   = &queue->data[OUT_QUEUE_FIXED];
    return true;
}

void out_queue_sending(out_queue_t *queue)
{
    queue->sending = queue->used > 0;
}

void out_queue_done(out_queue_t *queue)
{
    queue->sending = false;
    if (queue->used == 0) {
        return;
    }
    uint16_t first = (uint16_t)(OUT_QUEUE_FIXED + queue->data[AT_LENGTH]);
    queue->used    = (uint16_t)(queue->used - first);
    queue->last    = queue->last > first ? (uint16_t)(queue->last - first) : 0;
    memmove(queue->data, &queue->data[first], queue->used);
}
