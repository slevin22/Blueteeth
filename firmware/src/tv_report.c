/*
 * A TV box's reports. See tv_report.h.
 */

#include "tv_report.h"

#include <string.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    TV_KEYBOARD_LENGTH = 8,
    TV_MEDIA_LENGTH    = 4,
    TV_MOUSE_LENGTH    = 6,
    TV_PAD_LENGTH      = 13,

    TV_PAD_HAT    = 2, // offsets in the controller's
    TV_PAD_STICKS = 3,
    TV_HAT_NONE   = 8,
    TV_STICK_REST = 0x8000,
};

// USB HID 1.11, 6.2.2; usages from HID Usage Tables 1.5.
// clang-format off
const uint8_t TV_REPORT_MAP[] = {
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, // Generic Desktop, Keyboard
    0x85, TV_REPORT_KEYBOARD,
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, // modifiers
    0x95, 0x01, 0x75, 0x08, 0x81, 0x01,
    0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x95, 0x05, 0x75, 0x01, 0x91, 0x02, // LEDs
    0x95, 0x01, 0x75, 0x03, 0x91, 0x01,
    0x05, 0x07, 0x19, 0x00, 0x2A, 0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x95, 0x06, 0x75, 0x08, 0x81, 0x00,
    0xC0,

    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, // Consumer Control
    0x85, TV_REPORT_MEDIA,
    0x19, 0x00, 0x2A, 0xFF, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x03, 0x75, 0x10, 0x95, 0x02, 0x81, 0x00,
    0xC0,

    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, // Mouse
    0x85, TV_REPORT_MOUSE,
    0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02,
    0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0xC0, 0xC0,

    0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, // Game Pad
    0x85, TV_REPORT_PAD,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0F, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0F, 0x81, 0x02,
    0x95, 0x01, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x39, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3B, 0x01, 0x65, 0x14, // hat, in degrees
    0x75, 0x08, 0x95, 0x01, 0x81, 0x42,
    0x35, 0x00, 0x45, 0x00, 0x65, 0x00,
    0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, // X, Y, Z, Rz
    0x15, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x04, 0x81, 0x02,
    0x05, 0x02, 0x09, 0xC5, 0x09, 0xC4, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x02, 0x81, 0x02, // Brake, Accelerator
    0xC0,
};
// clang-format on

const size_t TV_REPORT_MAP_LENGTH = sizeof TV_REPORT_MAP;

// =============================================================================
// Helpers
// =============================================================================

// Report `id` with nothing held.
static tv_report_t tv_report_still(uint8_t id)
{
    tv_report_t report = {.id = id, .length = tv_report_length(id)};
    if (id == TV_REPORT_PAD) {
        report.data[TV_PAD_HAT] = TV_HAT_NONE;
        for (int axis = 0; axis < 4; axis++) {
            le_wr16(&report.data[TV_PAD_STICKS + 2 * axis], TV_STICK_REST);
        }
    }
    return report;
}

// What of it is held: a mouse's movement isn't.
static size_t tv_report_state_length(uint8_t id)
{
    return id == TV_REPORT_MOUSE ? 1 : tv_report_length(id);
}

static bool tv_report_same(const tv_report_t *a, const tv_report_t *b)
{
    return memcmp(a->data, b->data, tv_report_state_length(a->id)) == 0;
}

static bool tv_report_moves(const tv_report_t *mouse)
{
    static const uint8_t none[TV_MOUSE_LENGTH - 1] = {0};
    return memcmp(&mouse->data[1], none, sizeof none) != 0;
}

static int tv_clamp(int value, int most)
{
    return value > most ? most : value < -most ? -most : value;
}

// Joins `next` into `queued`, of the same id, if nothing is lost by it.
static bool tv_report_join(tv_report_t *queued, const tv_report_t *next)
{
    if (next->id == TV_REPORT_MOUSE && queued->data[0] == next->data[0]) {
        for (int at = 1; at <= 3; at += 2) {
            int sum = (int16_t)le_rd16(&queued->data[at]) + (int16_t)le_rd16(&next->data[at]);
            le_wr16(&queued->data[at], (uint16_t)(int16_t)tv_clamp(sum, INT16_MAX));
        }
        int wheel       = tv_clamp((int8_t)queued->data[5] + (int8_t)next->data[5], INT8_MAX);
        queued->data[5] = (uint8_t)(int8_t)wheel;
        return true;
    }
    if (next->id == TV_REPORT_PAD && memcmp(queued->data, next->data, TV_PAD_STICKS) == 0) {
        *queued = *next;
        return true;
    }
    return false;
}

static void tv_queue_remove(tv_queue_t *queue, size_t index)
{
    queue->count--;
    memmove(&queue->waiting[index], &queue->waiting[index + 1],
            (queue->count - index) * sizeof queue->waiting[0]);
}

// Makes room: the oldest whose state a later one of its id says anew. There is one, with more
// places than ids.
static void tv_queue_make_room(tv_queue_t *queue)
{
    for (size_t i = 0; i < queue->count; i++) {
        for (size_t later = i + 1; later < queue->count; later++) {
            if (queue->waiting[later].id == queue->waiting[i].id) {
                tv_queue_remove(queue, i);
                return;
            }
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

uint8_t tv_report_length(uint8_t id)
{
    static const uint8_t LENGTHS[TV_REPORT_COUNT] = {TV_KEYBOARD_LENGTH, TV_MEDIA_LENGTH,
                                                     TV_MOUSE_LENGTH, TV_PAD_LENGTH};
    return id >= 1 && id <= TV_REPORT_COUNT ? LENGTHS[id - 1] : 0;
}

void tv_queue_reset(tv_queue_t *queue)
{
    queue->count = 0;
    for (uint8_t id = 1; id <= TV_REPORT_COUNT; id++) {
        queue->last[id - 1] = tv_report_still(id);
    }
}

bool tv_queue_put(tv_queue_t *queue, uint8_t id, const uint8_t *data, size_t length)
{
    if (tv_report_length(id) == 0 || length != tv_report_length(id)) {
        return false;
    }
    tv_report_t report = {.id = id, .length = (uint8_t)length};
    memcpy(report.data, data, length);
    if (tv_report_same(&queue->last[id - 1], &report) &&
        !(id == TV_REPORT_MOUSE && tv_report_moves(&report))) {
        return true;
    }
    queue->last[id - 1] = report;
    for (size_t i = queue->count; i > 0; i--) {
        if (queue->waiting[i - 1].id == id) {
            if (tv_report_join(&queue->waiting[i - 1], &report)) {
                return true;
            }
            break;
        }
    }
    if (queue->count == TV_REPORT_QUEUED) {
        tv_queue_make_room(queue);
    }
    queue->waiting[queue->count++] = report;
    return true;
}

bool tv_queue_held(const tv_queue_t *queue)
{
    for (uint8_t id = 1; id <= TV_REPORT_COUNT; id++) {
        tv_report_t still = tv_report_still(id);
        if (!tv_report_same(&queue->last[id - 1], &still)) {
            return true;
        }
    }
    return false;
}

void tv_queue_release(tv_queue_t *queue)
{
    for (uint8_t id = 1; id <= TV_REPORT_COUNT; id++) {
        tv_report_t still = tv_report_still(id);
        (void)tv_queue_put(queue, id, still.data, still.length);
    }
}

bool tv_queue_take(tv_queue_t *queue, tv_report_t *out)
{
    if (queue->count == 0) {
        return false;
    }
    *out = queue->waiting[0];
    tv_queue_remove(queue, 0);
    return true;
}
