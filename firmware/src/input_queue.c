/*
 * Input reports on their way to the service. See input_queue.h and
 * protocol/tunnel.md §22.
 */

// =============================================================================
// Includes
// =============================================================================

#include "input_queue.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    // In the queue, before each report: number u32, time u32, length u16,
    // dev, generation, flags.
    KEPT_FIXED = 13,
    KEPT_FLAGS = 12,

    AGAIN_FIRST_MS  = 20, // a datagram not confirmed is sent again after this
    AGAIN_MOST_MS   = 80, // ...then after twice as long, up to this
    QUIET_MS        = 250, // nothing confirmed for this long: UDP doesn't get through
    // ...once it has: longer, since a weak network goes quiet for a moment.
    // The link would be no better then, and far slower to recover.
    QUIET_UDP_MS    = 1500,
    // With more than this on its way, or INPUT_FLYING_MOST datagrams, the
    // network can't keep up. New reports then wait for an answer or the next
    // sending again: each datagram carries all that is owed, and more of them
    // would only fill a slow radio, which would then never catch up.
    FLYING_BYTES    = INPUT_QUEUE_SIZE,
    PROBE_GAP_MS    = 100,
    PROBES          = 3,
    RETRY_FIRST_MS  = 2000, // UDP didn't work: try again after this
    RETRY_MOST_MS   = 60000,
    SETTLED_MS      = 10000, // UDP that lasted this long works: start afresh
};

// The queue keeps more of a report than a batch carries, so a whole queue
// always fits in one.
typedef char kept_covers_entry[(int)KEPT_FIXED >= (int)INPUT_ENTRY_FIXED ? 1 : -1];

// =============================================================================
// Helpers
// =============================================================================

static void put_u16(uint8_t *out, uint16_t value)
{
    out[0] = (uint8_t)value;
    out[1] = (uint8_t)(value >> 8);
}

static void put_u32(uint8_t *out, uint32_t value)
{
    put_u16(out, (uint16_t)value);
    put_u16(&out[2], (uint16_t)(value >> 16));
}

static uint16_t get_u16(const uint8_t *in)
{
    return (uint16_t)(in[0] | (in[1] << 8));
}

static uint32_t get_u32(const uint8_t *in)
{
    return (uint32_t)get_u16(in) | ((uint32_t)get_u16(&in[2]) << 16);
}

// Whether number `a` comes after `b`, across the wrap.
static bool after(uint32_t a, uint32_t b)
{
    return (int32_t)(a - b) > 0;
}

static size_t kept_size(const uint8_t *kept)
{
    return (size_t)KEPT_FIXED + get_u16(&kept[8]);
}

static void remove_at(input_queue_t *queue, size_t at)
{
    size_t size = kept_size(&queue->data[at]);
    memmove(&queue->data[at], &queue->data[at + size], queue->used - at - size);
    queue->used -= size;
}

static void remove_up_to(input_queue_t *queue, uint32_t number)
{
    while (queue->used > 0 && !after(get_u32(queue->data), number)) {
        remove_at(queue, 0);
    }
}

// Whether `newer` makes `older` worthless: the same device's, both state
// reports, with the same report ID and length.
static bool replaced_by(const uint8_t *older, const uint8_t *newer)
{
    return older[KEPT_FLAGS] != 0 && newer[KEPT_FLAGS] != 0 && older[10] == newer[10] &&
           older[11] == newer[11] && get_u16(&older[8]) == get_u16(&newer[8]) &&
           older[KEPT_FIXED] == newer[KEPT_FIXED];
}

// Lets go of one report: the oldest that a later one (or `next`, about to be
// added) replaces, else the oldest.
static void let_one_go(input_queue_t *queue, const uint8_t *next)
{
    queue->let_go++;
    for (size_t at = 0; at < queue->used; at += kept_size(&queue->data[at])) {
        const uint8_t *older = &queue->data[at];
        bool           found = replaced_by(older, next);
        for (size_t later = at + kept_size(older); !found && later < queue->used;
             later += kept_size(&queue->data[later])) {
            found = replaced_by(older, &queue->data[later]);
        }
        if (found) {
            remove_at(queue, at);
            return;
        }
    }
    remove_at(queue, 0);
}

static void take_road(input_queue_t *queue, input_road_t road, uint32_t now_ms)
{
    queue->road    = road;
    queue->road_ms = now_ms;
    queue->flights = 0;
    queue->moves++;
}

// UDP doesn't get through (any more): what isn't confirmed goes over the
// link, and UDP is left alone for a while.
static void back_to_link(input_queue_t *queue, uint32_t now_ms)
{
    if (queue->road == INPUT_ROAD_UDP) {
        if (now_ms - queue->road_ms >= SETTLED_MS) {
            queue->retry_ms = RETRY_FIRST_MS;
        }
        queue->written = queue->confirmed;
    } else {
        remove_up_to(queue, queue->written); // these went over the link
    }
    take_road(queue, INPUT_ROAD_LINK, now_ms);
    queue->probes   = PROBES;
    queue->probe_ms = now_ms + queue->retry_ms;
    queue->retry_ms = queue->retry_ms * 2 > RETRY_MOST_MS ? RETRY_MOST_MS : queue->retry_ms * 2;
}

// Whether a report that hasn't gone by UDP may go at once.
static bool new_may_go(const input_queue_t *queue)
{
    size_t bytes = 0;
    for (int i = 0; i < queue->flights; i++) {
        bytes += queue->flying[i].length;
    }
    return queue->last != queue->written && queue->flights < INPUT_FLYING_MOST &&
           (queue->flights == 0 || bytes + queue->used <= FLYING_BYTES);
}

// Forgets the `count` oldest datagrams on their way.
static void landed(input_queue_t *queue, int count)
{
    queue->flights = (uint8_t)(queue->flights - count);
    memmove(queue->flying, &queue->flying[count], queue->flights * sizeof queue->flying[0]);
}

static bool probing(const input_queue_t *queue)
{
    return queue->udp && queue->marked && queue->road != INPUT_ROAD_UDP;
}

// Whether a report in the queue goes with this batch. By UDP all of them do;
// over the link, those that haven't.
static bool goes(const input_queue_t *queue, input_send_t send, const uint8_t *kept)
{
    return queue->road == INPUT_ROAD_UDP ||
           (send == INPUT_SEND_LINK && after(get_u32(kept), queue->written));
}

// =============================================================================
// Public API
// =============================================================================

void input_queue_init(input_queue_t *queue, bool udp, uint32_t now_ms)
{
    memset(queue, 0, sizeof *queue);
    // Number 1 is no report: the first batch, over the link, only says that
    // everything the link carried before it has arrived once it's confirmed.
    queue->last     = 1;
    queue->udp      = udp;
    queue->probes   = PROBES;
    queue->probe_ms = now_ms;
    queue->retry_ms = RETRY_FIRST_MS;
    queue->road_ms  = now_ms;
}

bool input_queue_add(input_queue_t *queue, uint8_t dev, uint8_t generation, bool replaces,
                     uint32_t timestamp, const uint8_t *report, uint16_t length, uint32_t now_ms)
{
    size_t size = (size_t)KEPT_FIXED + length;
    if (length == 0 || size > sizeof queue->data) {
        return false;
    }
    uint8_t next[KEPT_FIXED + 1]; // as far as replaced_by() looks
    put_u32(next, queue->last + 1);
    put_u32(&next[4], timestamp);
    put_u16(&next[8], length);
    next[10]         = dev;
    next[11]         = generation;
    next[KEPT_FLAGS] = replaces ? 1 : 0;
    next[KEPT_FIXED] = report[0];
    while (queue->used + size > sizeof queue->data) {
        let_one_go(queue, next);
    }
    if (queue->used == 0) {
        queue->heard_ms = now_ms; // a confirmation is owed from now on
        queue->again_ms = AGAIN_FIRST_MS;
    }
    memcpy(&queue->data[queue->used], next, KEPT_FIXED);
    memcpy(&queue->data[queue->used + KEPT_FIXED], report, length);
    queue->used += size;
    queue->last++;
    return true;
}

input_send_t input_queue_next(const input_queue_t *queue, bool link_free, uint32_t now_ms,
                              size_t *length)
{
    input_send_t send = INPUT_SEND_NOTHING;
    if (queue->road == INPUT_ROAD_UDP) {
        bool again = queue->used > 0 && now_ms - queue->sent_ms >= queue->again_ms;
        send       = new_may_go(queue) || again ? INPUT_SEND_UDP : INPUT_SEND_NOTHING;
    } else if (queue->last != queue->written && link_free) {
        send = INPUT_SEND_LINK;
    } else if (probing(queue) && (int32_t)(now_ms - queue->probe_ms) >= 0) {
        send = INPUT_SEND_UDP;
    }
    *length = INPUT_BATCH_FIXED;
    for (size_t at = 0; at < queue->used; at += kept_size(&queue->data[at])) {
        if (goes(queue, send, &queue->data[at])) {
            *length += kept_size(&queue->data[at]) - KEPT_FIXED + INPUT_ENTRY_FIXED;
        }
    }
    return send;
}

void input_queue_encode(const input_queue_t *queue, input_send_t send, uint8_t *out)
{
    // A number that isn't in the batch is one let go of. So a probe, which
    // carries none, names only what the service has.
    bool     probe = send == INPUT_SEND_UDP && queue->road != INPUT_ROAD_UDP;
    uint32_t last  = probe ? queue->confirmed : queue->last;
    put_u32(out, last);
    out += INPUT_BATCH_FIXED;
    for (size_t at = 0; at < queue->used; at += kept_size(&queue->data[at])) {
        const uint8_t *kept = &queue->data[at];
        if (!goes(queue, send, kept)) {
            continue;
        }
        uint16_t length = get_u16(&kept[8]);
        put_u16(out, (uint16_t)(last - get_u32(kept)));
        out[2] = kept[10];
        out[3] = kept[11];
        memcpy(&out[4], &kept[4], 4); // the time
        put_u16(&out[8], length);
        memcpy(&out[INPUT_ENTRY_FIXED], &kept[KEPT_FIXED], length);
        out += INPUT_ENTRY_FIXED + length;
    }
}

void input_queue_sent(input_queue_t *queue, input_send_t send, uint32_t now_ms)
{
    if (send == INPUT_SEND_LINK) {
        queue->written = queue->last;
        queue->marked  = true;
        if (queue->road == INPUT_ROAD_LINK) {
            remove_up_to(queue, queue->written); // TCP sees to them
        }
    } else if (send == INPUT_SEND_UDP && queue->road == INPUT_ROAD_UDP) {
        if (!new_may_go(queue)) { // sent again
            queue->again_ms =
                queue->again_ms * 2 > AGAIN_MOST_MS ? AGAIN_MOST_MS : queue->again_ms * 2;
        }
        queue->written = queue->last;
        queue->sent_ms = now_ms;
        if (queue->flights == INPUT_FLYING_MOST) {
            landed(queue, 1);
        }
        queue->flying[queue->flights].last     = queue->last;
        queue->flying[queue->flights++].length = (uint16_t)queue->used;
    } else if (send == INPUT_SEND_UDP) {
        if (queue->road == INPUT_ROAD_BOTH) {
            queue->probe_ms = now_ms + AGAIN_FIRST_MS;
        } else if (--queue->probes > 0) {
            queue->probe_ms = now_ms + PROBE_GAP_MS;
        } else {
            back_to_link(queue, now_ms);
        }
    }
}

void input_queue_confirmed(input_queue_t *queue, uint32_t number, uint32_t now_ms)
{
    if (after(number, queue->last)) {
        return; // never sent
    }
    queue->heard_ms = now_ms;
    if (after(number, queue->confirmed)) {
        queue->confirmed = number;
        int count = 0;
        while (count < queue->flights && !after(queue->flying[count].last, number)) {
            count++;
        }
        landed(queue, count);
        // While more is on its way it goes on waiting as long as it did: a
        // slow radio would else be sent copies faster than it carries them.
        if (queue->flights == 0) {
            queue->again_ms = AGAIN_FIRST_MS;
        }
    }
    if (queue->road == INPUT_ROAD_LINK) {
        if (!probing(queue)) {
            return;
        }
        // UDP works both ways. From here on what goes over the link is kept
        // until it's confirmed; once all from before that is, nothing is
        // left on the link that a datagram could overtake for good.
        queue->kept_from = queue->written;
        take_road(queue, INPUT_ROAD_BOTH, now_ms);
        queue->probe_ms = now_ms + AGAIN_FIRST_MS;
    }
    remove_up_to(queue, queue->confirmed);
    if (queue->road == INPUT_ROAD_BOTH && !after(queue->kept_from, queue->confirmed)) {
        take_road(queue, INPUT_ROAD_UDP, now_ms);
        queue->sent_ms = now_ms;
    }
}

void input_queue_check(input_queue_t *queue, uint32_t now_ms)
{
    bool     owed  = queue->road == INPUT_ROAD_BOTH ||
                     (queue->road == INPUT_ROAD_UDP && queue->used > 0);
    uint32_t quiet = queue->road == INPUT_ROAD_UDP ? QUIET_UDP_MS : QUIET_MS;
    if (owed && now_ms - queue->heard_ms >= quiet) {
        back_to_link(queue, now_ms);
    }
}

uint32_t input_queue_due(const input_queue_t *queue, uint32_t now_ms)
{
    uint32_t at;
    if (queue->road == INPUT_ROAD_UDP) {
        if (queue->used == 0) {
            return INPUT_NEVER_MS;
        }
        at = new_may_go(queue) ? now_ms : queue->sent_ms + queue->again_ms;
    } else if (probing(queue)) {
        at = queue->probe_ms;
    } else {
        return INPUT_NEVER_MS;
    }
    return (int32_t)(at - now_ms) > 0 ? at - now_ms : 0;
}
