/*
 * Sound waiting for Bluetooth headphones. See audio_queue.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio_queue.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    US_PER_MS = 1000,
    // The headphones have a buffer of their own, so a packet this late still
    // plays in time; the ones after it follow at once.
    AUDIO_QUEUE_LATEST_US = 100000,
    // More numbers than this skipped: not loss, the service started again.
    AUDIO_QUEUE_MAX_GAP = 50,
    // The pace changes by this at most (1/128), in full when what waits is
    // this far from what was asked.
    AUDIO_QUEUE_PACE_DIVISOR = 128,
    AUDIO_QUEUE_PACE_FULL_MS = 40,
};

// =============================================================================
// Helpers
// =============================================================================

static audio_packet_t *audio_queue_first(audio_queue_t *queue)
{
    return &queue->packets[queue->first];
}

static void audio_queue_drop_first(audio_queue_t *queue)
{
    queue->waiting -= audio_queue_first(queue)->samples;
    queue->first = (uint8_t)((queue->first + 1) % AUDIO_QUEUE_PACKETS);
    queue->count--;
}

static uint32_t audio_queue_us(const audio_queue_t *queue, uint32_t samples)
{
    return (uint32_t)((uint64_t)samples * 1000000u / queue->rate);
}

// How much longer than its own length a packet of `length_us` takes now.
static int32_t audio_queue_correction(const audio_queue_t *queue, uint32_t length_us)
{
    int32_t off = (int32_t)queue->keep_ms - (int32_t)audio_queue_waiting_ms(queue);
    if (off > AUDIO_QUEUE_PACE_FULL_MS) {
        off = AUDIO_QUEUE_PACE_FULL_MS;
    } else if (off < -AUDIO_QUEUE_PACE_FULL_MS) {
        off = -AUDIO_QUEUE_PACE_FULL_MS;
    }
    return (int32_t)length_us * off / (AUDIO_QUEUE_PACE_FULL_MS * AUDIO_QUEUE_PACE_DIVISOR);
}

// =============================================================================
// Public API
// =============================================================================

void audio_queue_init(audio_queue_t *queue, uint32_t rate, uint16_t frame_samples)
{
    queue->first         = 0;
    queue->count         = 0;
    queue->state         = AUDIO_QUEUE_STOPPED;
    queue->rate          = rate;
    queue->frame_samples = frame_samples;
    queue->keep_ms       = 0;
    queue->started       = false;
    queue->last          = 0;
    queue->waiting       = 0;
    queue->due_us        = 0;
    queue->clock         = 0;
    queue->missing       = 0;
    queue->late          = 0;
    queue->empty         = 0;
}

void audio_queue_play(audio_queue_t *queue, bool playing, uint16_t keep_ms)
{
    queue->keep_ms = keep_ms;
    if (!playing) {
        queue->state   = AUDIO_QUEUE_STOPPED;
        queue->count   = 0;
        queue->waiting = 0;
        queue->started = false;
    } else if (queue->state == AUDIO_QUEUE_STOPPED) {
        queue->state = AUDIO_QUEUE_FILLING;
    }
}

void audio_queue_put(audio_queue_t *queue, uint16_t number, uint8_t frames, const uint8_t *data,
                     uint16_t length)
{
    if (queue->state == AUDIO_QUEUE_STOPPED || length > AUDIO_QUEUE_MAX_DATA) {
        return;
    }
    uint16_t ahead = (uint16_t)(number - queue->last);
    uint16_t gap   = 0;
    if (queue->started) {
        if (ahead == 0 || ahead > UINT16_MAX / 2) {
            queue->late++;
            return;
        }
        if (ahead <= AUDIO_QUEUE_MAX_GAP) {
            gap = (uint16_t)(ahead - 1);
        }
    }
    queue->started = true;
    queue->last    = number;
    queue->missing = (uint16_t)(queue->missing + gap);
    if (queue->count == AUDIO_QUEUE_PACKETS) {
        audio_queue_drop_first(queue);
        queue->late++;
    }
    audio_packet_t *packet = &queue->packets[(queue->first + queue->count) % AUDIO_QUEUE_PACKETS];
    packet->number         = number;
    packet->gap            = gap;
    packet->samples        = (uint16_t)(frames * queue->frame_samples);
    packet->length         = (uint16_t)(AUDIO_QUEUE_HEADER + length);
    packet->data[0]        = frames;
    memcpy(&packet->data[AUDIO_QUEUE_HEADER], data, length);
    queue->count++;
    queue->waiting += packet->samples;
    if (queue->state == AUDIO_QUEUE_PLAYING && queue->count == 1) {
        // The one before it has gone: the missing ones' time passes first.
        queue->due_us += audio_queue_us(queue, (uint32_t)gap * packet->samples);
        queue->clock += (uint32_t)gap * packet->samples;
        packet->gap = 0;
    }
}

const audio_packet_t *audio_queue_due(audio_queue_t *queue, uint32_t now_us)
{
    bool full = queue->count == AUDIO_QUEUE_PACKETS;
    if (queue->state == AUDIO_QUEUE_FILLING && queue->count > 0 &&
        (full || audio_queue_waiting_ms(queue) >= queue->keep_ms)) {
        queue->state                  = AUDIO_QUEUE_PLAYING;
        queue->due_us                 = now_us;
        audio_queue_first(queue)->gap = 0;
    }
    if (queue->state != AUDIO_QUEUE_PLAYING) {
        return NULL;
    }
    int32_t over = (int32_t)(now_us - queue->due_us);
    if (over < 0) {
        return NULL;
    }
    if (over > AUDIO_QUEUE_LATEST_US) {
        // Silence was heard: start over, with the sound that was asked for.
        queue->state = AUDIO_QUEUE_FILLING;
        queue->empty++;
        return audio_queue_waiting_ms(queue) >= queue->keep_ms && queue->count > 0
                   ? audio_queue_due(queue, now_us)
                   : NULL;
    }
    return queue->count > 0 ? audio_queue_first(queue) : NULL;
}

void audio_queue_sent(audio_queue_t *queue)
{
    if (queue->count == 0) {
        return;
    }
    uint16_t samples = audio_queue_first(queue)->samples;
    uint32_t length  = audio_queue_us(queue, samples);
    audio_queue_drop_first(queue);
    queue->due_us += length;
    queue->due_us = (uint32_t)((int32_t)queue->due_us + audio_queue_correction(queue, length));
    queue->clock += samples;
    if (queue->count > 0) {
        audio_packet_t *next = audio_queue_first(queue);
        queue->due_us += audio_queue_us(queue, (uint32_t)next->gap * next->samples);
        queue->clock += (uint32_t)next->gap * next->samples;
        next->gap = 0;
    }
}

uint32_t audio_queue_wait_us(const audio_queue_t *queue, uint32_t now_us, uint32_t longest_us)
{
    if (queue->state != AUDIO_QUEUE_PLAYING) {
        return longest_us;
    }
    int32_t until = (int32_t)(queue->due_us - now_us);
    if (until <= 0) {
        return queue->count > 0 ? 0 : US_PER_MS;
    }
    return (uint32_t)until < longest_us ? (uint32_t)until : longest_us;
}

uint16_t audio_queue_waiting_ms(const audio_queue_t *queue)
{
    return (uint16_t)((uint64_t)queue->waiting * 1000u / queue->rate);
}
