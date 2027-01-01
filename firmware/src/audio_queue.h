/*
 * Sound waiting for Bluetooth headphones (protocol/tunnel.md §25): packets of
 * SBC frames, given out at the pace of their sample rate.
 *
 * It fills to what the service asks to keep, then plays. A packet that never
 * came leaves its time empty, so the rest stays on time; one that comes after
 * its turn is dropped. If it runs out for longer than the headphones' own
 * buffer covers, it fills again. The service's clock and the node's differ by
 * a few parts in a million: playing a little faster or slower when more or
 * less waits than asked makes up for that.
 *
 * Pure module: no SDK headers, so it is unit tested on the host. Times are
 * microseconds that wrap round.
 */

#ifndef AUDIO_QUEUE_H
#define AUDIO_QUEUE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    AUDIO_QUEUE_PACKETS = 24,
    // SBC frames in one Bluetooth packet: a 3-DH5 packet carries 1021 bytes.
    AUDIO_QUEUE_MAX_DATA = 1024,
    // A2DP's own header before the frames: how many there are.
    AUDIO_QUEUE_HEADER = 1,
};

typedef enum {
    AUDIO_QUEUE_STOPPED = 0, // as in AUDIO_STATUS
    AUDIO_QUEUE_FILLING = 1,
    AUDIO_QUEUE_PLAYING = 2,
} audio_queue_state_t;

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint16_t number;
    uint16_t gap;     // packets missing just before it
    uint16_t samples; // for each channel
    uint16_t length;  // with the header
    uint8_t  data[AUDIO_QUEUE_HEADER + AUDIO_QUEUE_MAX_DATA];
} audio_packet_t;

typedef struct {
    audio_packet_t      packets[AUDIO_QUEUE_PACKETS];
    uint8_t             first;
    uint8_t             count;
    audio_queue_state_t state;
    uint32_t            rate;          // samples a second
    uint16_t            frame_samples; // for each channel
    uint16_t            keep_ms;
    bool                started; // `last` is set
    uint16_t            last;    // the newest number that came
    uint32_t            waiting; // samples in the packets
    uint32_t            due_us;  // when the first one's turn is
    uint32_t            clock;   // samples played, for the packets' timestamps
    uint16_t            missing;
    uint16_t            late;
    uint16_t            empty;
} audio_queue_t;

// =============================================================================
// Public API
// =============================================================================

// Empty, stopped, for frames of `frame_samples` at `rate`. The counts restart.
void audio_queue_init(audio_queue_t *queue, uint32_t rate, uint16_t frame_samples);

// Starts filling, or changes what is kept while it runs; or stops and drops
// what waits.
void audio_queue_play(audio_queue_t *queue, bool playing, uint16_t keep_ms);

// A packet of `frames` SBC frames that came. Full, the oldest makes room.
void audio_queue_put(audio_queue_t *queue, uint16_t number, uint8_t frames, const uint8_t *data,
                     uint16_t length);

// The packet whose turn it is at `now_us`, or NULL. It stays until
// audio_queue_sent().
const audio_packet_t *audio_queue_due(audio_queue_t *queue, uint32_t now_us);

// That packet is on its way.
void audio_queue_sent(audio_queue_t *queue);

// How long until the next look, at most `longest_us`.
uint32_t audio_queue_wait_us(const audio_queue_t *queue, uint32_t now_us, uint32_t longest_us);

uint16_t audio_queue_waiting_ms(const audio_queue_t *queue);

#endif // AUDIO_QUEUE_H
