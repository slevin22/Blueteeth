/*
 * Tunnel message payloads. See tunnel_msg.h and protocol/tunnel.md §4.
 */

// =============================================================================
// Includes
// =============================================================================

#include "tunnel_msg.h"

#include <string.h>

#include "tunnel_frame.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    HELLO_LEN            = 8,
    DEV_CONNECTED_FIXED  = 19, // everything but the name and descriptor
    DEV_DISCONNECTED_LEN = 2,
    PING_LEN             = 4,
    PONG_LEN             = 8,
    GET_REPORT_LEN       = 5,
    REPORT_REPLY_FIXED   = 5, // everything but the report
    ERROR_LEN            = 4,
    OUTPUT_REPORT_FIXED  = 2,
};

// =============================================================================
// Types
// =============================================================================

// Appends to a payload buffer, remembering whether anything didn't fit.
typedef struct {
    uint8_t *out;
    size_t   size;
    size_t   used;
    bool     overflow;
} writer_t;

// =============================================================================
// Helpers
// =============================================================================

static writer_t writer_start(uint8_t *out, size_t size)
{
    return (writer_t){.out = out, .size = size, .used = 0, .overflow = false};
}

static void put_bytes(writer_t *writer, const void *data, size_t length)
{
    if (writer->overflow || writer->size - writer->used < length) {
        writer->overflow = true;
        return;
    }
    if (length > 0) {
        memcpy(writer->out + writer->used, data, length);
    }
    writer->used += length;
}

static void put_u8(writer_t *writer, uint8_t value)
{
    put_bytes(writer, &value, 1);
}

static void put_u16(writer_t *writer, uint16_t value)
{
    uint8_t bytes[2] = {(uint8_t)value, (uint8_t)(value >> 8)};
    put_bytes(writer, bytes, sizeof bytes);
}

static void put_u32(writer_t *writer, uint32_t value)
{
    put_u16(writer, (uint16_t)value);
    put_u16(writer, (uint16_t)(value >> 16));
}

static size_t writer_finish(const writer_t *writer)
{
    return writer->overflow ? 0 : writer->used;
}

static uint16_t get_u16(const uint8_t *in)
{
    return (uint16_t)(in[0] | (in[1] << 8));
}

static uint32_t get_u32(const uint8_t *in)
{
    return (uint32_t)get_u16(in) | ((uint32_t)get_u16(in + 2) << 16);
}

// =============================================================================
// Public API: node to service
// =============================================================================

size_t tunnel_hello_encode(const tunnel_hello_t *hello, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u16(&writer, hello->protocol_version);
    put_u8(&writer, hello->firmware_major);
    put_u8(&writer, hello->firmware_minor);
    put_u8(&writer, hello->firmware_patch);
    put_u8(&writer, hello->max_devices);
    put_u16(&writer, hello->max_payload);
    return writer_finish(&writer);
}

size_t tunnel_dev_connected_encode(const tunnel_dev_connected_t *dev, uint8_t *out, size_t out_size)
{
    size_t total = (size_t)DEV_CONNECTED_FIXED + dev->name_length + dev->descriptor_length;
    if (dev->name_length > TUNNEL_MAX_NAME || dev->descriptor_length == 0 ||
        total > TUNNEL_MAX_PAYLOAD) {
        return 0;
    }
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, dev->dev);
    put_u8(&writer, dev->transport);
    put_u8(&writer, dev->address_type);
    put_bytes(&writer, dev->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, dev->id_source);
    put_u16(&writer, dev->vendor_id);
    put_u16(&writer, dev->product_id);
    put_u16(&writer, dev->version);
    put_u8(&writer, dev->name_length);
    put_bytes(&writer, dev->name, dev->name_length);
    put_u16(&writer, dev->descriptor_length);
    put_bytes(&writer, dev->descriptor, dev->descriptor_length);
    return writer_finish(&writer);
}

size_t tunnel_dev_disconnected_encode(const tunnel_dev_disconnected_t *dev, uint8_t *out,
                                      size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, dev->dev);
    put_u8(&writer, dev->reason);
    return writer_finish(&writer);
}

size_t tunnel_input_report_encode(const tunnel_input_report_t *report, uint8_t *out,
                                  size_t out_size)
{
    if (report->length == 0) {
        return 0;
    }
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, report->dev);
    put_bytes(&writer, report->report, report->length);
    return writer_finish(&writer);
}

size_t tunnel_report_reply_encode(const tunnel_report_reply_t *reply, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, reply->dev);
    put_u16(&writer, reply->request);
    put_u8(&writer, reply->status);
    put_u8(&writer, reply->report_type);
    if (reply->status == TUNNEL_REPLY_OK && reply->length > 0) {
        put_bytes(&writer, reply->report, reply->length);
    }
    return writer_finish(&writer);
}

size_t tunnel_log_encode(const tunnel_log_t *log, uint8_t *out, size_t out_size)
{
    uint16_t length = log->length < TUNNEL_MAX_LOG_TEXT ? log->length : TUNNEL_MAX_LOG_TEXT;
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, log->level);
    put_bytes(&writer, log->text, length);
    return writer_finish(&writer);
}

// =============================================================================
// Public API: service to node
// =============================================================================

bool tunnel_output_report_decode(const uint8_t *payload, size_t length,
                                 tunnel_output_report_t *report)
{
    if (length < OUTPUT_REPORT_FIXED + 1) {
        return false; // at least one report byte
    }
    report->dev         = payload[0];
    report->report_type = payload[1];
    report->length      = (uint16_t)(length - OUTPUT_REPORT_FIXED);
    report->report      = payload + OUTPUT_REPORT_FIXED;
    return true;
}

bool tunnel_get_report_decode(const uint8_t *payload, size_t length, tunnel_get_report_t *request)
{
    if (length < GET_REPORT_LEN) {
        return false;
    }
    request->dev         = payload[0];
    request->report_type = payload[1];
    request->report_id   = payload[2];
    request->request     = get_u16(payload + 3);
    return true;
}

// =============================================================================
// Public API: either way
// =============================================================================

size_t tunnel_ping_encode(const tunnel_ping_t *ping, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u32(&writer, ping->cookie);
    return writer_finish(&writer);
}

size_t tunnel_pong_encode(const tunnel_ping_t *pong, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u32(&writer, pong->cookie);
    put_u32(&writer, pong->ping_time);
    return writer_finish(&writer);
}

size_t tunnel_error_encode(const tunnel_error_t *error, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, error->code);
    put_u8(&writer, error->frame_type);
    put_u16(&writer, error->frame_seq);
    return writer_finish(&writer);
}

bool tunnel_ping_decode(const uint8_t *payload, size_t length, tunnel_ping_t *ping)
{
    if (length < PING_LEN) {
        return false;
    }
    ping->cookie    = get_u32(payload);
    ping->ping_time = 0;
    return true;
}

bool tunnel_pong_decode(const uint8_t *payload, size_t length, tunnel_ping_t *pong)
{
    if (length < PONG_LEN) {
        return false;
    }
    pong->cookie    = get_u32(payload);
    pong->ping_time = get_u32(payload + 4);
    return true;
}

bool tunnel_error_decode(const uint8_t *payload, size_t length, tunnel_error_t *error)
{
    if (length < ERROR_LEN) {
        return false;
    }
    error->code       = payload[0];
    error->frame_type = payload[1];
    error->frame_seq  = get_u16(payload + 2);
    return true;
}
