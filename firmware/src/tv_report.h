/*
 * What a node is to a TV box (protocol/tunnel.md §26): its HID descriptor, and the reports that
 * wait for the radio. No SDK headers, so host tests compile it.
 */

#ifndef TV_REPORT_H
#define TV_REPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Types
// =============================================================================

// Report ids, as TV_INPUT has them.
enum {
    TV_REPORT_KEYBOARD = 1,
    TV_REPORT_MEDIA    = 2,
    TV_REPORT_MOUSE    = 3,
    TV_REPORT_PAD      = 4,
    TV_REPORT_COUNT    = 4,

    TV_REPORT_MAX    = 13, // the longest, the controller's
    TV_REPORT_QUEUED = 24,
};

typedef struct {
    uint8_t id;
    uint8_t length;
    uint8_t data[TV_REPORT_MAX];
} tv_report_t;

// Every one is zeroed by tv_queue_reset() before its first use.
typedef struct {
    tv_report_t waiting[TV_REPORT_QUEUED]; // oldest first
    size_t      count;
    tv_report_t last[TV_REPORT_COUNT]; // what each report said last, by id - 1
} tv_queue_t;

// =============================================================================
// Public API
// =============================================================================

// The HID report descriptor.
extern const uint8_t TV_REPORT_MAP[];
extern const size_t  TV_REPORT_MAP_LENGTH;

// The bytes of report `id`; 0 for none.
uint8_t tv_report_length(uint8_t id);

// Nothing waits and nothing is held.
void tv_queue_reset(tv_queue_t *queue);

// Adds a report. One that says nothing new is dropped. False only for an id or length that isn't
// one.
bool tv_queue_put(tv_queue_t *queue, uint8_t id, const uint8_t *data, size_t length);

// Whether any report's last word was that something is held.
bool tv_queue_held(const tv_queue_t *queue);

// Lets go of everything held, after what waits.
void tv_queue_release(tv_queue_t *queue);

// The oldest that waits, which it takes out. False if there is none.
bool tv_queue_take(tv_queue_t *queue, tv_report_t *out);

#endif // TV_REPORT_H
