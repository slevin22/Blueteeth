/*
 * What a node that is a Bluetooth controller says and hears. See pad_hid.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pad_hid.h"

#include <string.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

// HIDP message types: a message's first four bits.
enum {
    HIDP_CONTROL      = 0x1,
    HIDP_GET_REPORT   = 0x4,
    HIDP_SET_REPORT   = 0x5,
    HIDP_GET_PROTOCOL = 0x6,
    HIDP_SET_PROTOCOL = 0x7,
    HIDP_DATA         = 0xA,

    HIDP_UNPLUG = 0x5, // HIDP_CONTROL: virtual cable unplug
};

// =============================================================================
// Identity
// =============================================================================

bool pad_identity_read(const uint8_t *payload, size_t length, pad_identity_t *out)
{
    if (length < 1) {
        return false;
    }
    if (payload[0] == PAD_KIND_CONVERTED) {
        memset(out, 0, sizeof *out);
        return true;
    }
    if (payload[0] != PAD_KIND_AS_IS || length < PAD_IDENTITY_HEAD + 1) {
        return false;
    }
    size_t name       = payload[PAD_IDENTITY_HEAD];
    size_t at_neutral = PAD_IDENTITY_HEAD + 1 + name;
    if (name < 1 || name > PAD_MAX_NAME || length < at_neutral + 1 ||
        memchr(&payload[PAD_IDENTITY_HEAD + 1], 0, name) != NULL) {
        return false;
    }
    size_t neutral       = payload[at_neutral];
    size_t at_descriptor = at_neutral + 1 + neutral;
    if (neutral > PAD_MAX_NEUTRAL || length <= at_descriptor ||
        length - at_descriptor > PAD_MAX_DESCRIPTOR) {
        return false;
    }
    memset(out, 0, sizeof *out);
    out->kind         = payload[0];
    out->device_class = payload[1] | ((uint32_t)payload[2] << 8) | ((uint32_t)payload[3] << 16);
    out->id_source    = payload[4];
    out->vendor_id    = le_rd16(&payload[5]);
    out->product_id   = le_rd16(&payload[7]);
    out->version      = le_rd16(&payload[9]);
    memcpy(out->name, &payload[PAD_IDENTITY_HEAD + 1], name);
    memcpy(out->neutral, &payload[at_neutral + 1], neutral);
    out->neutral_length    = (uint8_t)neutral;
    out->descriptor_length = (uint16_t)(length - at_descriptor);
    memcpy(out->descriptor, &payload[at_descriptor], out->descriptor_length);
    return true;
}

bool pad_identity_same(const pad_identity_t *a, const pad_identity_t *b)
{
    // `neutral` isn't seen by the receiver.
    return a->kind == b->kind && a->device_class == b->device_class &&
           a->id_source == b->id_source && a->vendor_id == b->vendor_id &&
           a->product_id == b->product_id && a->version == b->version &&
           strcmp(a->name, b->name) == 0 && a->descriptor_length == b->descriptor_length &&
           memcmp(a->descriptor, b->descriptor, a->descriptor_length) == 0;
}

static uint32_t pad_mark(uint32_t mark, const uint8_t *bytes, size_t length) // FNV-1a
{
    for (size_t i = 0; i < length; i++) {
        mark = (mark ^ bytes[i]) * 16777619u;
    }
    return mark;
}

uint32_t pad_identity_mark(const pad_identity_t *identity)
{
    uint8_t head[11] = {identity->kind, (uint8_t)identity->device_class,
                        (uint8_t)(identity->device_class >> 8),
                        (uint8_t)(identity->device_class >> 16), identity->id_source};
    le_wr16(&head[5], identity->vendor_id);
    le_wr16(&head[7], identity->product_id);
    le_wr16(&head[9], identity->version);
    uint32_t mark = pad_mark(2166136261u, head, sizeof head);
    mark          = pad_mark(mark, (const uint8_t *)identity->name, strlen(identity->name) + 1);
    return pad_mark(mark, identity->descriptor, identity->descriptor_length);
}

// =============================================================================
// What the receiver says
// =============================================================================

static pad_says_t pad_shake(uint8_t result)
{
    pad_says_t says = {.what = PAD_SAYS_SHAKE, .shake = result};
    return says;
}

static pad_says_t pad_report(const uint8_t *message, size_t length, bool shakes)
{
    uint8_t type = message[0] & 0x03;
    if (type != PAD_REPORT_OUTPUT && type != PAD_REPORT_FEATURE) {
        pad_says_t nothing = {0};
        return shakes ? pad_shake(PAD_SHAKE_INVALID) : nothing;
    }
    pad_says_t says = {.what   = PAD_SAYS_REPORT,
                       .shake  = PAD_SHAKE_OK,
                       .shakes = shakes,
                       .type   = type,
                       .report = &message[1],
                       .length = length - 1};
    return says;
}

pad_says_t pad_hid_hear(const uint8_t *message, size_t length, bool interrupt)
{
    pad_says_t says = {0};
    if (length < 1) {
        return says;
    }
    uint8_t kind = message[0] >> 4;
    if (kind == HIDP_DATA) {
        return length < 2 ? says : pad_report(message, length, false);
    }
    if (interrupt) {
        return says;
    }
    switch (kind) {
    case HIDP_CONTROL:
        // Suspend and the rest need no answer.
        says.what = (message[0] & 0x0F) == HIDP_UNPLUG ? PAD_SAYS_UNPLUG : PAD_SAYS_NOTHING;
        return says;
    case HIDP_GET_REPORT:
        says.what = PAD_SAYS_ASK;
        says.type = message[0] & 0x03;
        says.id   = length >= 2 ? message[1] : 0;
        return says.type == 0 ? pad_shake(PAD_SHAKE_INVALID) : says;
    case HIDP_SET_REPORT:
        return length < 2 ? pad_shake(PAD_SHAKE_INVALID) : pad_report(message, length, true);
    case HIDP_GET_PROTOCOL:
        says.what = PAD_SAYS_PROTOCOL;
        return says;
    case HIDP_SET_PROTOCOL:
        // Bit 0: report mode. It has no boot mode.
        return pad_shake((message[0] & 1) != 0 ? PAD_SHAKE_OK : PAD_SHAKE_UNSUPPORTED);
    default:
        return pad_shake(PAD_SHAKE_UNSUPPORTED);
    }
}

// =============================================================================
// The reports that wait
// =============================================================================

void pad_queue_reset(pad_queue_t *queue)
{
    queue->first = 0;
    queue->count = 0;
}

bool pad_queue_put(pad_queue_t *queue, const uint8_t *report, size_t length)
{
    if (length < 1 || length > PAD_MAX_REPORT) {
        return false;
    }
    if (queue->count == PAD_QUEUE) {
        pad_queue_sent(queue);
    }
    pad_report_t *slot = &queue->waiting[(queue->first + queue->count) % PAD_QUEUE];
    slot->length       = (uint16_t)length;
    memcpy(slot->data, report, length);
    queue->count++;
    return true;
}

const pad_report_t *pad_queue_next(const pad_queue_t *queue)
{
    return queue->count == 0 ? NULL : &queue->waiting[queue->first];
}

void pad_queue_sent(pad_queue_t *queue)
{
    if (queue->count > 0) {
        queue->first = (uint8_t)((queue->first + 1) % PAD_QUEUE);
        queue->count--;
    }
}
