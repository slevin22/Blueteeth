/*
 * Tunnel message payloads. See tunnel_msg.h and protocol/tunnel.md §4.
 */

// =============================================================================
// Includes
// =============================================================================

#include "tunnel_msg.h"

#include <string.h>

#include "le.h"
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
    uint8_t bytes[2];
    le_wr16(bytes, value);
    put_bytes(writer, bytes, sizeof bytes);
}

static void put_u32(writer_t *writer, uint32_t value)
{
    uint8_t bytes[4];
    le_wr32(bytes, value);
    put_bytes(writer, bytes, sizeof bytes);
}

static size_t writer_finish(const writer_t *writer)
{
    return writer->overflow ? 0 : writer->used;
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

size_t tunnel_node_board_encode(uint8_t features, const char *board, const char *serial,
                                uint8_t *out, size_t out_size)
{
    size_t length        = strlen(board);
    size_t serial_length = serial != NULL ? strlen(serial) : 0;
    if (length > TUNNEL_MAX_NAME || serial_length > TUNNEL_MAX_SERIAL) {
        return 0;
    }
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, features);
    put_u8(&writer, (uint8_t)length);
    put_bytes(&writer, board, length);
    if (serial != NULL) {
        put_u8(&writer, (uint8_t)serial_length);
        put_bytes(&writer, serial, serial_length);
    }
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
    request->request     = le_rd16(payload + 3);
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
    ping->cookie    = le_rd32(payload);
    ping->ping_time = 0;
    return true;
}

bool tunnel_pong_decode(const uint8_t *payload, size_t length, tunnel_ping_t *pong)
{
    if (length < PONG_LEN) {
        return false;
    }
    pong->cookie    = le_rd32(payload);
    pong->ping_time = le_rd32(payload + 4);
    return true;
}

bool tunnel_error_decode(const uint8_t *payload, size_t length, tunnel_error_t *error)
{
    if (length < ERROR_LEN) {
        return false;
    }
    error->code       = payload[0];
    error->frame_type = payload[1];
    error->frame_seq  = le_rd16(payload + 2);
    return true;
}

// =============================================================================
// Public API: pairing (§12)
// =============================================================================

size_t tunnel_scan_result_encode(const tunnel_scan_result_t *result, uint8_t *out,
                                 size_t out_size)
{
    if (result->name_length > TUNNEL_MAX_NAME) {
        return 0;
    }
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, result->transport);
    put_u8(&writer, result->address_type);
    put_bytes(&writer, result->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, (uint8_t)result->rssi);
    put_u16(&writer, (uint16_t)result->class_of_device);
    put_u8(&writer, (uint8_t)(result->class_of_device >> 16));
    put_u16(&writer, result->appearance);
    put_u8(&writer, result->flags);
    put_u8(&writer, result->name_length);
    put_bytes(&writer, result->name, result->name_length);
    return writer_finish(&writer);
}

size_t tunnel_unknown_device_encode(const tunnel_unknown_device_t *device, uint8_t *out,
                                    size_t out_size)
{
    if (device->name_length > TUNNEL_MAX_NAME) {
        return 0;
    }
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, device->transport);
    put_u8(&writer, device->address_type);
    put_bytes(&writer, device->address, TUNNEL_ADDRESS_LEN);
    put_u16(&writer, (uint16_t)device->class_of_device);
    put_u8(&writer, (uint8_t)(device->class_of_device >> 16));
    put_u16(&writer, device->appearance);
    put_u8(&writer, device->seconds);
    put_u8(&writer, device->name_length);
    put_bytes(&writer, device->name, device->name_length);
    return writer_finish(&writer);
}

size_t tunnel_pair_prompt_encode(const tunnel_pair_prompt_t *prompt, uint8_t *out,
                                 size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_bytes(&writer, prompt->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, prompt->kind);
    put_u32(&writer, prompt->passkey);
    return writer_finish(&writer);
}

size_t tunnel_address_status_encode(const uint8_t address[TUNNEL_ADDRESS_LEN], uint8_t status,
                                    uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_bytes(&writer, address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, status);
    return writer_finish(&writer);
}

bool tunnel_pair_decode(const uint8_t *payload, size_t length, tunnel_pair_t *pair)
{
    if (length < TUNNEL_PAIR_LEN) {
        return false;
    }
    pair->transport    = payload[0];
    pair->address_type = payload[1];
    memcpy(pair->address, payload + 2, TUNNEL_ADDRESS_LEN);
    pair->audio = length > TUNNEL_PAIR_LEN && (payload[TUNNEL_PAIR_LEN] & TUNNEL_PAIR_AUDIO) != 0;
    return pair->transport == TUNNEL_TRANSPORT_CLASSIC || pair->transport == TUNNEL_TRANSPORT_LE;
}

size_t tunnel_audio_format_encode(const tunnel_audio_format_t *format, uint8_t *out,
                                  size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, format->dev);
    put_u8(&writer, format->codec);
    put_u16(&writer, format->rate);
    put_u8(&writer, format->channels);
    put_u8(&writer, format->blocks);
    put_u8(&writer, format->subbands);
    put_u8(&writer, format->allocation);
    put_u8(&writer, format->bitpool_min);
    put_u8(&writer, format->bitpool_max);
    put_u16(&writer, format->max_payload);
    put_u8(&writer, format->volume);
    return writer_finish(&writer);
}

size_t tunnel_audio_status_encode(const tunnel_audio_status_t *status, uint8_t *out,
                                  size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, status->dev);
    put_u8(&writer, status->state);
    put_u16(&writer, status->waiting_ms);
    put_u16(&writer, status->missing);
    put_u16(&writer, status->late);
    put_u16(&writer, status->empty);
    return writer_finish(&writer);
}

bool tunnel_audio_play_decode(const uint8_t *payload, size_t length, uint8_t *dev, bool *playing,
                              uint16_t *keep_ms)
{
    if (length < TUNNEL_AUDIO_PLAY_LEN) {
        return false;
    }
    *dev     = payload[0];
    *playing = payload[1] != 0;
    *keep_ms = le_rd16(payload + 2);
    return true;
}

bool tunnel_audio_data_decode(const uint8_t *payload, size_t length, tunnel_audio_data_t *data)
{
    if (length <= TUNNEL_AUDIO_DATA_FIXED || length > TUNNEL_MAX_PAYLOAD) {
        return false;
    }
    data->dev    = payload[0];
    data->number = le_rd16(payload + 1);
    data->frames = payload[3];
    data->data   = payload + TUNNEL_AUDIO_DATA_FIXED;
    data->length = (uint16_t)(length - TUNNEL_AUDIO_DATA_FIXED);
    return data->frames >= 1 && data->frames <= TUNNEL_AUDIO_MAX_FRAMES &&
           data->length % data->frames == 0;
}

bool tunnel_unknown_answer_decode(const uint8_t *payload, size_t length,
                                  uint8_t address[TUNNEL_ADDRESS_LEN], uint8_t *answer)
{
    if (length < TUNNEL_UNKNOWN_ANSWER_LEN || payload[6] > TUNNEL_UNKNOWN_ALLOW) {
        return false;
    }
    memcpy(address, payload, TUNNEL_ADDRESS_LEN);
    *answer = payload[6];
    return true;
}

bool tunnel_pair_input_decode(const uint8_t *payload, size_t length, tunnel_pair_prompt_t *input)
{
    if (length < TUNNEL_PAIR_PROMPT_LEN) {
        return false;
    }
    memcpy(input->address, payload, TUNNEL_ADDRESS_LEN);
    input->kind    = payload[6];
    input->passkey = le_rd32(payload + 7);
    return true;
}

bool tunnel_address_decode(const uint8_t *payload, size_t length,
                           uint8_t address[TUNNEL_ADDRESS_LEN])
{
    if (length < TUNNEL_ADDRESS_LEN) {
        return false;
    }
    memcpy(address, payload, TUNNEL_ADDRESS_LEN);
    return true;
}

// =============================================================================
// Public API: bond records (§12)
// =============================================================================

size_t tunnel_bond_record_encode(const bond_record_t *record, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    if (record->kind == BOND_RECORD_CLASSIC) {
        const bond_classic_t *classic = &record->as.classic;
        put_u8(&writer, TUNNEL_TRANSPORT_CLASSIC);
        put_u8(&writer, 0);
        put_bytes(&writer, classic->address, TUNNEL_ADDRESS_LEN);
        put_u8(&writer, classic->key_type);
        put_bytes(&writer, classic->link_key, BOND_TEXT_KEY_LEN);
    } else if (record->kind == BOND_RECORD_LE) {
        const bond_le_t *le = &record->as.le;
        put_u8(&writer, TUNNEL_TRANSPORT_LE);
        put_u8(&writer, le->address_type);
        put_bytes(&writer, le->address, TUNNEL_ADDRESS_LEN);
        put_bytes(&writer, le->irk, BOND_TEXT_KEY_LEN);
        put_u16(&writer, le->ediv);
        put_bytes(&writer, le->rand, BOND_TEXT_RAND_LEN);
        put_bytes(&writer, le->ltk, BOND_TEXT_KEY_LEN);
        put_u8(&writer, le->key_size);
        put_u8(&writer, le->authenticated ? 1 : 0);
        put_u8(&writer, le->authorized ? 1 : 0);
        put_u8(&writer, le->secure_connection ? 1 : 0);
    } else {
        return 0;
    }
    return writer_finish(&writer);
}

static bool tunnel_is_bool(uint8_t value)
{
    return value <= 1;
}

bool tunnel_bond_record_decode(const uint8_t *payload, size_t length, bond_record_t *record)
{
    if (length < TUNNEL_BOND_CLASSIC_LEN) {
        return false;
    }
    uint8_t transport    = payload[0];
    uint8_t address_type = payload[1];
    const uint8_t *at    = payload + 2 + TUNNEL_ADDRESS_LEN;

    if (transport == TUNNEL_TRANSPORT_CLASSIC) {
        if (address_type != 0 || at[0] > BOND_TEXT_MAX_LINK_KEY_TYPE) {
            return false;
        }
        record->kind               = BOND_RECORD_CLASSIC;
        bond_classic_t *classic    = &record->as.classic;
        memcpy(classic->address, payload + 2, TUNNEL_ADDRESS_LEN);
        classic->key_type = at[0];
        memcpy(classic->link_key, at + 1, BOND_TEXT_KEY_LEN);
        return true;
    }
    if (transport != TUNNEL_TRANSPORT_LE || length < TUNNEL_BOND_LE_LEN ||
        address_type > BOND_TEXT_MAX_LE_ADDRESS_TYPE) {
        return false;
    }
    const uint8_t *flags = at + BOND_TEXT_KEY_LEN + 2 + BOND_TEXT_RAND_LEN + BOND_TEXT_KEY_LEN;
    uint8_t        key_size = flags[0];
    if (key_size < BOND_TEXT_MIN_KEY_SIZE || key_size > BOND_TEXT_MAX_KEY_SIZE ||
        !tunnel_is_bool(flags[1]) || !tunnel_is_bool(flags[2]) || !tunnel_is_bool(flags[3])) {
        return false;
    }
    record->kind  = BOND_RECORD_LE;
    bond_le_t *le = &record->as.le;
    le->address_type = address_type;
    memcpy(le->address, payload + 2, TUNNEL_ADDRESS_LEN);
    memcpy(le->irk, at, BOND_TEXT_KEY_LEN);
    at += BOND_TEXT_KEY_LEN;
    le->ediv = le_rd16(at);
    at += 2;
    memcpy(le->rand, at, BOND_TEXT_RAND_LEN);
    at += BOND_TEXT_RAND_LEN;
    memcpy(le->ltk, at, BOND_TEXT_KEY_LEN);
    le->key_size          = key_size;
    le->authenticated     = flags[1] == 1;
    le->authorized        = flags[2] == 1;
    le->secure_connection = flags[3] == 1;
    return true;
}

// =============================================================================
// Public API: NODE_SETTINGS lists (§13)
// =============================================================================

void tunnel_settings_start(tunnel_settings_reader_t *reader, const uint8_t *payload, size_t length)
{
    reader->payload = payload;
    reader->length  = length;
    reader->at      = 0;
}

bool tunnel_settings_next(tunnel_settings_reader_t *reader, uint8_t *key, uint8_t *value_length,
                          const uint8_t **value)
{
    size_t left = reader->length - reader->at;
    if (left < 2) {
        return false;
    }
    const uint8_t *entry = reader->payload + reader->at;
    if (left - 2 < entry[1]) {
        return false; // cut off
    }
    *key          = entry[0];
    *value_length = entry[1];
    *value        = entry + 2;
    reader->at += (size_t)2 + entry[1];
    return true;
}

bool tunnel_settings_valid(const uint8_t *payload, size_t length)
{
    tunnel_settings_reader_t reader;
    tunnel_settings_start(&reader, payload, length);
    uint8_t        key;
    uint8_t        value_length;
    const uint8_t *value;
    while (tunnel_settings_next(&reader, &key, &value_length, &value)) {
    }
    return reader.at == length;
}

bool tunnel_settings_put(uint8_t *out, size_t out_size, size_t *used, uint8_t key,
                         const uint8_t *value, uint8_t value_length)
{
    if (*used > out_size || out_size - *used < (size_t)2 + value_length) {
        return false;
    }
    out[*used]     = key;
    out[*used + 1] = value_length;
    if (value_length > 0) {
        memcpy(out + *used + 2, value, value_length);
    }
    *used += (size_t)2 + value_length;
    return true;
}

// =============================================================================
// Public API: the shared identity (§15)
// ======================================================================
// =============================================================================

size_t tunnel_identity_encode(const tunnel_identity_t *identity, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_bytes(&writer, identity->active, TUNNEL_ADDRESS_LEN);
    put_bytes(&writer, identity->factory, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, identity->flags);
    put_u8(&writer, identity->bonds);
    return writer_finish(&writer);
}

size_t tunnel_identity_record_encode(const bond_identity_t *identity, uint8_t *out,
                                     size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_bytes(&writer, identity->address, TUNNEL_ADDRESS_LEN);
    put_bytes(&writer, identity->ir, BOND_TEXT_KEY_LEN);
    put_bytes(&writer, identity->er, BOND_TEXT_KEY_LEN);
    return writer_finish(&writer);
}

bool tunnel_identity_record_decode(const uint8_t *payload, size_t length,
                                   bond_identity_t *identity)
{
    static const uint8_t zero[TUNNEL_ADDRESS_LEN] = {0};
    if (length < TUNNEL_IDENTITY_RECORD_LEN || memcmp(payload, zero, TUNNEL_ADDRESS_LEN) == 0) {
        return false;
    }
    memcpy(identity->address, payload, TUNNEL_ADDRESS_LEN);
    memcpy(identity->ir, payload + TUNNEL_ADDRESS_LEN, BOND_TEXT_KEY_LEN);
    memcpy(identity->er, payload + TUNNEL_ADDRESS_LEN + BOND_TEXT_KEY_LEN, BOND_TEXT_KEY_LEN);
    return true;
}

// =============================================================================
// Public API: choosing a room (§14)
// =============================================================================

size_t tunnel_adv_seen_encode(const tunnel_adv_seen_t *seen, uint8_t *out, size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, seen->address_type);
    put_bytes(&writer, seen->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, (uint8_t)seen->rssi);
    put_u8(&writer, seen->kind);
    put_u8(&writer, seen->flags);
    return writer_finish(&writer);
}

size_t tunnel_connect_failed_encode(const tunnel_connect_t *device, uint8_t status, uint8_t *out,
                                    size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, device->address_type);
    put_bytes(&writer, device->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, status);
    return writer_finish(&writer);
}

size_t tunnel_link_signal_encode(const tunnel_link_signal_t *signal, uint8_t *out,
                                 size_t out_size)
{
    writer_t writer = writer_start(out, out_size);
    put_u8(&writer, signal->transport);
    put_bytes(&writer, signal->address, TUNNEL_ADDRESS_LEN);
    put_u8(&writer, (uint8_t)signal->rssi);
    put_u8(&writer, signal->seconds);
    return writer_finish(&writer);
}

bool tunnel_arbitration_decode(const uint8_t *payload, size_t length, uint8_t *mode)
{
    if (length < TUNNEL_ARBITRATION_LEN || payload[0] > TUNNEL_ARBITRATION_SERVICE) {
        return false;
    }
    *mode = payload[0];
    return true;
}

bool tunnel_connect_decode(const uint8_t *payload, size_t length, tunnel_connect_t *device)
{
    if (length < TUNNEL_CONNECT_LEN) {
        return false;
    }
    device->address_type = payload[0];
    memcpy(device->address, payload + 1, TUNNEL_ADDRESS_LEN);
    return true;
}

// count u8, then per entry: address[6] (most significant first), choice u8.
bool tunnel_handoff_overrides_decode(const uint8_t *payload, size_t length,
                                     tunnel_handoff_override_t *entries, uint8_t *count)
{
    if (length < 1 || payload[0] > TUNNEL_MAX_HANDOFF_OVERRIDES ||
        length - 1 < (size_t)payload[0] * TUNNEL_HANDOFF_OVERRIDE_LEN) {
        return false;
    }
    *count = payload[0];
    for (uint8_t i = 0; i < *count; i++) {
        const uint8_t *entry = payload + 1 + (size_t)i * TUNNEL_HANDOFF_OVERRIDE_LEN;
        memcpy(entries[i].address, entry, TUNNEL_ADDRESS_LEN);
        entries[i].choice = entry[TUNNEL_ADDRESS_LEN];
    }
    return true;
}

size_t tunnel_handoff_overrides_encode(const tunnel_handoff_override_t *entries, uint8_t count,
                                       uint8_t *out, size_t out_size)
{
    size_t size = 1 + (size_t)count * TUNNEL_HANDOFF_OVERRIDE_LEN;
    if (count > TUNNEL_MAX_HANDOFF_OVERRIDES || out_size < size) {
        return 0;
    }
    out[0] = count;
    for (uint8_t i = 0; i < count; i++) {
        uint8_t *entry = out + 1 + (size_t)i * TUNNEL_HANDOFF_OVERRIDE_LEN;
        memcpy(entry, entries[i].address, TUNNEL_ADDRESS_LEN);
        entry[TUNNEL_ADDRESS_LEN] = entries[i].choice;
    }
    return size;
}

size_t tunnel_console_status_encode(const tunnel_console_status_t *status, uint8_t *out,
                                    size_t size)
{
    if (size < TUNNEL_CONSOLE_STATUS_SIZE) {
        return 0;
    }
    out[0] = (uint8_t)((status->attached ? 1 : 0) | (status->asleep ? 2 : 0));
    out[1] = status->asked;
    return TUNNEL_CONSOLE_STATUS_SIZE;
}
