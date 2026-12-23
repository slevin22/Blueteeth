/*
 * Tunnel frames. See tunnel_frame.h and protocol/tunnel.md.
 */

// =============================================================================
// Includes
// =============================================================================

#include "tunnel_frame.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    CRC_POLYNOMIAL = 0x1021,
    CRC_INITIAL    = 0xFFFF,

    // Header field offsets (protocol/tunnel.md §2).
    OFFSET_TYPE      = 2,
    OFFSET_FLAGS     = 3,
    OFFSET_SEQ       = 4,
    OFFSET_LENGTH    = 6,
    OFFSET_TIMESTAMP = 8,
};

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
    put_u16(out + 2, (uint16_t)(value >> 16));
}

static uint16_t get_u16(const uint8_t *in)
{
    return (uint16_t)(in[0] | (in[1] << 8));
}

static uint32_t get_u32(const uint8_t *in)
{
    return (uint32_t)get_u16(in) | ((uint32_t)get_u16(in + 2) << 16);
}

// Removes the first `count` bytes of the buffer. What they leave behind is
// wiped: a frame may hold a key or a password (standards §1.2).
static void reader_drop(tunnel_reader_t *reader, size_t count)
{
    memmove(reader->buffer, reader->buffer + count, reader->used - count);
    reader->used -= count;
    memset(reader->buffer + reader->used, 0, count);
}

// Drops everything before the first possible magic. A last byte equal to the
// magic's first byte is kept: the rest may still arrive.
static void reader_skip_to_magic(tunnel_reader_t *reader)
{
    size_t i = 0;
    while (i < reader->used) {
        if (reader->buffer[i] == TUNNEL_MAGIC_0 &&
            (i + 1 == reader->used || reader->buffer[i + 1] == TUNNEL_MAGIC_1)) {
            break;
        }
        i++;
    }
    reader->discarded += (uint32_t)i;
    reader_drop(reader, i);
}

// =============================================================================
// Public API
// =============================================================================

uint16_t tunnel_crc16(const uint8_t *data, size_t length)
{
    uint16_t crc = CRC_INITIAL;
    for (size_t i = 0; i < length; i++) {
        crc ^= (uint16_t)(data[i] << 8);
        for (int bit = 0; bit < 8; bit++) {
            crc = (crc & 0x8000) ? (uint16_t)((crc << 1) ^ CRC_POLYNOMIAL) : (uint16_t)(crc << 1);
        }
    }
    return crc;
}

size_t tunnel_frame_encode(const tunnel_frame_t *frame, uint8_t *out, size_t out_size)
{
    size_t total = (size_t)TUNNEL_OVERHEAD + frame->length;
    if (frame->length > TUNNEL_MAX_PAYLOAD || out_size < total) {
        return 0;
    }
    out[0]            = TUNNEL_MAGIC_0;
    out[1]            = TUNNEL_MAGIC_1;
    out[OFFSET_TYPE]  = frame->type;
    out[OFFSET_FLAGS] = frame->flags;
    put_u16(out + OFFSET_SEQ, frame->seq);
    put_u16(out + OFFSET_LENGTH, frame->length);
    put_u32(out + OFFSET_TIMESTAMP, frame->timestamp);
    if (frame->length > 0) {
        memcpy(out + TUNNEL_HEADER_LEN, frame->payload, frame->length);
    }
    size_t crc_at = (size_t)TUNNEL_HEADER_LEN + frame->length;
    put_u16(out + crc_at, tunnel_crc16(out, crc_at));
    return total;
}

void tunnel_reader_init(tunnel_reader_t *reader)
{
    reader->used      = 0;
    reader->returned  = 0;
    reader->discarded = 0;
}

size_t tunnel_reader_add(tunnel_reader_t *reader, const uint8_t *data, size_t length)
{
    if (reader->returned > 0) {
        reader_drop(reader, reader->returned);
        reader->returned = 0;
    }
    size_t room  = sizeof reader->buffer - reader->used;
    size_t count = length < room ? length : room;
    memcpy(reader->buffer + reader->used, data, count);
    reader->used += count;
    return count;
}

bool tunnel_reader_next(tunnel_reader_t *reader, tunnel_frame_t *frame)
{
    if (reader->returned > 0) {
        reader_drop(reader, reader->returned);
        reader->returned = 0;
    }
    for (;;) {
        reader_skip_to_magic(reader);
        if (reader->used < TUNNEL_HEADER_LEN) {
            return false;
        }
        uint16_t length = get_u16(reader->buffer + OFFSET_LENGTH);
        if (length > TUNNEL_MAX_PAYLOAD) {
            reader->discarded++;
            reader_drop(reader, 1); // not a frame; look again from the next byte
            continue;
        }
        size_t crc_at = (size_t)TUNNEL_HEADER_LEN + length;
        if (reader->used < crc_at + TUNNEL_CRC_LEN) {
            return false;
        }
        if (get_u16(reader->buffer + crc_at) != tunnel_crc16(reader->buffer, crc_at)) {
            reader->discarded++;
            reader_drop(reader, 1);
            continue;
        }
        frame->type      = reader->buffer[OFFSET_TYPE];
        frame->flags     = reader->buffer[OFFSET_FLAGS];
        frame->seq       = get_u16(reader->buffer + OFFSET_SEQ);
        frame->timestamp = get_u32(reader->buffer + OFFSET_TIMESTAMP);
        frame->length    = length;
        frame->payload   = reader->buffer + TUNNEL_HEADER_LEN;
        reader->returned = crc_at + TUNNEL_CRC_LEN;
        return true;
    }
}

void tunnel_reader_feed(tunnel_reader_t *reader, const uint8_t *data, size_t length,
                        void (*take)(const tunnel_frame_t *frame))
{
    size_t offset = 0;
    while (offset < length) {
        size_t taken = tunnel_reader_add(reader, &data[offset], length - offset);
        offset += taken;
        bool           found = false;
        tunnel_frame_t frame;
        while (tunnel_reader_next(reader, &frame)) {
            found = true;
            take(&frame);
        }
        if (taken == 0 && !found) {
            break; // can't happen (see tunnel_reader_add); never spin
        }
    }
}

size_t tunnel_reader_waiting(const tunnel_reader_t *reader)
{
    return reader->used - reader->returned;
}

void tunnel_reader_give_up(tunnel_reader_t *reader)
{
    if (reader->returned > 0) {
        reader_drop(reader, reader->returned);
        reader->returned = 0;
    }
    if (reader->used > 0) {
        reader->discarded++;
        reader_drop(reader, 1);
    }
}
