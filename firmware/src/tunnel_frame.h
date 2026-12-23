/*
 * Tunnel frames (protocol/tunnel.md §2 and §3): building them, and finding
 * them in a byte stream.
 *
 * Pure module: no SDK headers, so it is unit tested on the host against the
 * shared vectors in protocol/vectors.txt.
 */

#ifndef TUNNEL_FRAME_H
#define TUNNEL_FRAME_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    TUNNEL_MAGIC_0     = 0x52, // 'R'
    TUNNEL_MAGIC_1     = 0x4D, // 'M'
    TUNNEL_HEADER_LEN  = 12,
    TUNNEL_CRC_LEN     = 2,
    TUNNEL_OVERHEAD    = TUNNEL_HEADER_LEN + TUNNEL_CRC_LEN,
    TUNNEL_MAX_PAYLOAD = 2048,
    TUNNEL_MAX_FRAME   = TUNNEL_OVERHEAD + TUNNEL_MAX_PAYLOAD,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint8_t        type;
    uint8_t        flags;
    uint16_t       seq;
    uint32_t       timestamp; // sender's clock, microseconds
    uint16_t       length;    // payload length
    const uint8_t *payload;   // NULL allowed when length is 0
} tunnel_frame_t;

// Finds frames in a byte stream. Keeps at most one frame's worth of bytes.
typedef struct {
    uint8_t  buffer[TUNNEL_MAX_FRAME];
    size_t   used;
    size_t   returned;  // length of the frame last returned, removed on the next call
    uint32_t discarded; // bytes thrown away while looking for frames
} tunnel_reader_t;

// =============================================================================
// Public API
// =============================================================================

// CRC-16/CCITT-FALSE (protocol/tunnel.md §2.3).
uint16_t tunnel_crc16(const uint8_t *data, size_t length);

// Writes `frame` into `out`. Returns the frame's size, or 0 if the payload is
// over TUNNEL_MAX_PAYLOAD or `out` is too small.
size_t tunnel_frame_encode(const tunnel_frame_t *frame, uint8_t *out, size_t out_size);

void tunnel_reader_init(tunnel_reader_t *reader);

// Takes bytes from the stream. Returns how many it took: fewer than `length`
// only when it holds a complete frame, so call tunnel_reader_next() and then
// offer the rest again.
size_t tunnel_reader_add(tunnel_reader_t *reader, const uint8_t *data, size_t length);

// Gets the next complete frame, if there is one. The frame's payload points
// into the reader and stays valid until the next call to either function.
bool tunnel_reader_next(tunnel_reader_t *reader, tunnel_frame_t *frame);

// Both of the above in turn for all of `data`: calls `take` with each frame it
// completes, in order.
void tunnel_reader_feed(tunnel_reader_t *reader, const uint8_t *data, size_t length,
                        void (*take)(const tunnel_frame_t *frame));

// How many bytes it holds that aren't part of a frame it returned.
size_t tunnel_reader_waiting(const tunnel_reader_t *reader);

// The rest of the frame it is waiting for isn't coming (the sender stopped
// in the middle): its first byte is thrown away, so tunnel_reader_next()
// looks for a frame in what follows. Until nothing waits, call the two in turn.
void tunnel_reader_give_up(tunnel_reader_t *reader);

#endif
