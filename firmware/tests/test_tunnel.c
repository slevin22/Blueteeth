/*
 * Unit tests for tunnel_frame and tunnel_msg, against the shared vectors in
 * protocol/vectors.txt (path in TUNNEL_VECTORS_PATH, set by CMake). The Rust
 * codec in the service is tested against the same file.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "test_harness.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    MAX_FRAMES    = 64,
    MAX_STREAMS   = 16,
    MAX_NAME      = 32,
    MAX_LINE      = 3 * TUNNEL_MAX_FRAME * 2, // generous: hex doubles the size
    MAX_IN_STREAM = 8,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    char     name[MAX_NAME];
    uint8_t  type;
    uint16_t seq;
    uint32_t timestamp;
    uint8_t  payload[TUNNEL_MAX_PAYLOAD];
    size_t   payload_length;
    uint8_t  bytes[TUNNEL_MAX_FRAME];
    size_t   length;
} vector_frame_t;

typedef struct {
    char    name[MAX_NAME];
    uint8_t input[2 * TUNNEL_MAX_FRAME];
    size_t  input_length;
    int     expected[MAX_IN_STREAM]; // indexes into vector_frames
    size_t  expected_count;
} vector_stream_t;

// =============================================================================
// State
// =============================================================================

static vector_frame_t  vector_frames[MAX_FRAMES];
static size_t          vector_frame_count;
static vector_stream_t vector_streams[MAX_STREAMS];
static size_t          vector_stream_count;
static char            line[MAX_LINE];

// =============================================================================
// Helpers: loading the vectors
// =============================================================================

static size_t from_hex(const char *hex, uint8_t *out, size_t out_size)
{
    if (strcmp(hex, "-") == 0) {
        return 0;
    }
    size_t length = strlen(hex) / 2;
    if (length > out_size) {
        printf("  vector too long\n");
        exit(1);
    }
    for (size_t i = 0; i < length; i++) {
        unsigned int byte;
        if (sscanf(hex + 2 * i, "%2x", &byte) != 1) {
            printf("  bad hex in vectors\n");
            exit(1);
        }
        out[i] = (uint8_t)byte;
    }
    return length;
}

static int frame_index(const char *name)
{
    for (size_t i = 0; i < vector_frame_count; i++) {
        if (strcmp(vector_frames[i].name, name) == 0) {
            return (int)i;
        }
    }
    printf("  stream names unknown frame %s\n", name);
    exit(1);
}

static const vector_frame_t *vector(const char *name)
{
    return &vector_frames[frame_index(name)];
}

static void load_vectors(void)
{
    FILE *file = fopen(TUNNEL_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("can't open %s\n", TUNNEL_VECTORS_PATH);
        exit(1);
    }
    while (fgets(line, sizeof line, file) != NULL) {
        line[strcspn(line, "\r\n")] = '\0';
        char *kind                  = strtok(line, " ");
        if (kind == NULL || kind[0] == '#') {
            continue;
        }
        if (strcmp(kind, "frame") == 0) {
            vector_frame_t *f = &vector_frames[vector_frame_count++];
            snprintf(f->name, sizeof f->name, "%s", strtok(NULL, " "));
            f->type           = (uint8_t)strtoul(strtok(NULL, " "), NULL, 10);
            f->seq            = (uint16_t)strtoul(strtok(NULL, " "), NULL, 10);
            f->timestamp      = (uint32_t)strtoul(strtok(NULL, " "), NULL, 10);
            f->payload_length = from_hex(strtok(NULL, " "), f->payload, sizeof f->payload);
            f->length         = from_hex(strtok(NULL, " "), f->bytes, sizeof f->bytes);
        } else if (strcmp(kind, "stream") == 0) {
            vector_stream_t *s = &vector_streams[vector_stream_count++];
            snprintf(s->name, sizeof s->name, "%s", strtok(NULL, " "));
            s->input_length = from_hex(strtok(NULL, " "), s->input, sizeof s->input);
            char *names     = strtok(NULL, " ");
            if (strcmp(names, "-") != 0) {
                for (char *name = strtok(names, ","); name != NULL; name = strtok(NULL, ",")) {
                    s->expected[s->expected_count++] = frame_index(name);
                }
            }
        }
    }
    fclose(file);
}

// =============================================================================
// Helpers: checking
// =============================================================================

static int same_frame(const tunnel_frame_t *frame, const vector_frame_t *expected)
{
    return frame->type == expected->type && frame->seq == expected->seq &&
           frame->timestamp == expected->timestamp && frame->flags == 0 &&
           frame->length == expected->payload_length &&
           (frame->length == 0 || memcmp(frame->payload, expected->payload, frame->length) == 0);
}

// Reads `input` with a fresh reader, `step` bytes at a time, and checks the
// frames found are exactly `expected`.
static void check_reading(const uint8_t *input, size_t length, size_t step, const int *expected,
                          size_t expected_count, const char *what)
{
    static tunnel_reader_t reader;
    tunnel_reader_init(&reader);
    size_t found = 0;
    size_t at    = 0;
    while (at < length) {
        size_t chunk = length - at < step ? length - at : step;
        at += tunnel_reader_add(&reader, input + at, chunk);
        tunnel_frame_t frame;
        while (tunnel_reader_next(&reader, &frame)) {
            if (found >= expected_count || !same_frame(&frame, &vector_frames[expected[found]])) {
                printf("  %s (step %zu): frame %zu wrong or unexpected\n", what, step, found);
                test_harness_failures++;
                return;
            }
            found++;
        }
    }
    test_harness_checks++;
    if (found != expected_count) {
        test_harness_failures++;
        printf("  %s (step %zu): %zu frames, expected %zu\n", what, step, found, expected_count);
    }
}

static int payload_is(const uint8_t *payload, size_t length, const char *vector_name)
{
    const vector_frame_t *f = vector(vector_name);
    return length == f->payload_length && memcmp(payload, f->payload, length) == 0;
}

// =============================================================================
// Tests: frames
// =============================================================================

static void crc_matches_the_check_value(void)
{
    CHECK(tunnel_crc16((const uint8_t *)"123456789", 9) == 0x29B1);
}

static void frames_encode_to_the_vectors(void)
{
    static uint8_t out[TUNNEL_MAX_FRAME];
    for (size_t i = 0; i < vector_frame_count; i++) {
        const vector_frame_t *f     = &vector_frames[i];
        tunnel_frame_t        frame = {.type      = f->type,
                                       .seq       = f->seq,
                                       .timestamp = f->timestamp,
                                       .length    = (uint16_t)f->payload_length,
                                       .payload   = f->payload};
        size_t                n     = tunnel_frame_encode(&frame, out, sizeof out);
        CHECK(n == f->length && memcmp(out, f->bytes, n) == 0);
    }
}

static void frames_decode_whole_and_byte_by_byte(void)
{
    for (size_t i = 0; i < vector_frame_count; i++) {
        int index = (int)i;
        check_reading(vector_frames[i].bytes, vector_frames[i].length, TUNNEL_MAX_FRAME, &index, 1,
                      vector_frames[i].name);
        check_reading(vector_frames[i].bytes, vector_frames[i].length, 1, &index, 1,
                      vector_frames[i].name);
    }
}

static void streams_give_the_expected_frames(void)
{
    for (size_t i = 0; i < vector_stream_count; i++) {
        const vector_stream_t *s       = &vector_streams[i];
        size_t                 steps[] = {1, 7, 64, sizeof s->input};
        for (size_t k = 0; k < sizeof steps / sizeof steps[0]; k++) {
            check_reading(s->input, s->input_length, steps[k], s->expected, s->expected_count,
                          s->name);
        }
    }
}

static void encode_refuses_what_breaks_the_limits(void)
{
    static uint8_t payload[TUNNEL_MAX_PAYLOAD + 1];
    static uint8_t out[TUNNEL_MAX_FRAME + 1];
    tunnel_frame_t frame = {.type = 1, .length = TUNNEL_MAX_PAYLOAD + 1, .payload = payload};
    CHECK(tunnel_frame_encode(&frame, out, sizeof out) == 0);
    frame.length = 4;
    CHECK(tunnel_frame_encode(&frame, out, TUNNEL_OVERHEAD + 3) == 0); // no room
    CHECK(tunnel_frame_encode(&frame, out, TUNNEL_OVERHEAD + 4) == TUNNEL_OVERHEAD + 4);
}

static void junk_is_counted(void)
{
    static tunnel_reader_t reader;
    tunnel_reader_init(&reader);
    const uint8_t junk[] = {0x00, 0x01, 0x02};
    tunnel_reader_add(&reader, junk, sizeof junk);
    tunnel_frame_t frame;
    CHECK(!tunnel_reader_next(&reader, &frame));
    CHECK(reader.discarded == 3);
}

// =============================================================================
// Tests: messages
// =============================================================================

static void node_messages_encode_to_the_vectors(void)
{
    uint8_t out[TUNNEL_MAX_PAYLOAD];
    size_t  n;

    tunnel_hello_t hello = {.protocol_version = 1,
                            .firmware_major   = 0,
                            .firmware_minor   = 4,
                            .firmware_patch   = 0,
                            .max_devices      = 5,
                            .max_payload      = TUNNEL_MAX_PAYLOAD};
    n                    = tunnel_hello_encode(&hello, out, sizeof out);
    CHECK(payload_is(out, n, "hello"));

    static const char      name[]       = "Xbox Wireless Controller";
    static const uint8_t   descriptor[] = {0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0};
    tunnel_dev_connected_t dev          = {.dev               = 1,
                                           .transport         = TUNNEL_TRANSPORT_LE,
                                           .address_type      = 0,
                                           .address           = {0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2},
                                           .id_source         = TUNNEL_ID_SOURCE_SIG,
                                           .vendor_id         = 0x045E,
                                           .product_id        = 0x0B13,
                                           .version           = 0x0509,
                                           .name_length       = (uint8_t)strlen(name),
                                           .name              = name,
                                           .descriptor_length = sizeof descriptor,
                                           .descriptor        = descriptor};
    n                                   = tunnel_dev_connected_encode(&dev, out, sizeof out);
    CHECK(payload_is(out, n, "dev_connected"));

    static const uint8_t  report[] = {0x01, 0x80, 0x80, 0x7F, 0x7F, 0x00, 0x00, 0x00};
    tunnel_input_report_t input    = {.dev = 0, .length = sizeof report, .report = report};
    n                              = tunnel_input_report_encode(&input, out, sizeof out);
    CHECK(payload_is(out, n, "input"));

    tunnel_dev_disconnected_t gone = {.dev = 1, .reason = 0x13};
    n                              = tunnel_dev_disconnected_encode(&gone, out, sizeof out);
    CHECK(payload_is(out, n, "dev_disconnected"));

    tunnel_log_t log = {.level = TUNNEL_LOG_INFO, .length = 10, .text = "node ready"};
    n                = tunnel_log_encode(&log, out, sizeof out);
    CHECK(payload_is(out, n, "log"));

    tunnel_ping_t ping = {.cookie = 1};
    n                  = tunnel_ping_encode(&ping, out, sizeof out);
    CHECK(payload_is(out, n, "ping"));

    tunnel_ping_t pong = {.cookie = 0xDEADBEEF, .ping_time = 123456};
    n                  = tunnel_pong_encode(&pong, out, sizeof out);
    CHECK(payload_is(out, n, "pong"));

    tunnel_error_t error = {.code = TUNNEL_ERROR_UNKNOWN_TYPE, .frame_type = 0x7F, .frame_seq = 7};
    n                    = tunnel_error_encode(&error, out, sizeof out);
    CHECK(payload_is(out, n, "error"));

    const uint8_t         feature[] = {5, 1, 2};
    tunnel_report_reply_t reply     = {.dev         = 0,
                                       .request     = 0x1234,
                                       .status      = TUNNEL_REPLY_OK,
                                       .report_type = TUNNEL_REPORT_FEATURE,
                                       .length      = sizeof feature,
                                       .report      = feature};
    n                               = tunnel_report_reply_encode(&reply, out, sizeof out);
    CHECK(payload_is(out, n, "report_reply"));
    reply = (tunnel_report_reply_t){.dev         = 2,
                                    .request     = 7,
                                    .status      = TUNNEL_REPLY_BUSY,
                                    .report_type = TUNNEL_REPORT_FEATURE,
                                    .length      = sizeof feature, // dropped: not OK
                                    .report      = feature};
    n     = tunnel_report_reply_encode(&reply, out, sizeof out);
    CHECK(payload_is(out, n, "report_reply_busy"));
}

static void received_messages_decode_from_the_vectors(void)
{
    const vector_frame_t  *f = vector("output");
    tunnel_output_report_t output;
    CHECK(tunnel_output_report_decode(f->payload, f->payload_length, &output));
    CHECK(output.dev == 1 && output.report_type == TUNNEL_REPORT_OUTPUT && output.length == 2);
    CHECK(output.report[0] == 1 && output.report[1] == 2);

    tunnel_get_report_t get;
    f = vector("get_report");
    CHECK(tunnel_get_report_decode(f->payload, f->payload_length, &get));
    CHECK(get.dev == 0 && get.report_type == TUNNEL_REPORT_FEATURE && get.report_id == 5);
    CHECK(get.request == 0x1234);
    CHECK(!tunnel_get_report_decode(f->payload, 4, &get));

    tunnel_ping_t ping;
    f = vector("ping");
    CHECK(tunnel_ping_decode(f->payload, f->payload_length, &ping) && ping.cookie == 1);
    f = vector("pong");
    CHECK(tunnel_pong_decode(f->payload, f->payload_length, &ping));
    CHECK(ping.cookie == 0xDEADBEEF && ping.ping_time == 123456);

    tunnel_error_t error;
    f = vector("error");
    CHECK(tunnel_error_decode(f->payload, f->payload_length, &error));
    CHECK(error.code == 1 && error.frame_type == 0x7F && error.frame_seq == 7);
}

static void short_payloads_are_refused(void)
{
    const uint8_t          bytes[8] = {0};
    tunnel_output_report_t output;
    tunnel_ping_t          ping;
    tunnel_error_t         error;
    CHECK(!tunnel_output_report_decode(bytes, 2, &output)); // no report byte
    CHECK(!tunnel_ping_decode(bytes, 3, &ping));
    CHECK(!tunnel_pong_decode(bytes, 7, &ping));
    CHECK(!tunnel_error_decode(bytes, 3, &error));
    // Longer is fine: later versions may add fields.
    CHECK(tunnel_ping_decode(bytes, 8, &ping));
}

static void encoders_enforce_message_limits(void)
{
    static uint8_t         descriptor[TUNNEL_MAX_PAYLOAD];
    static uint8_t         out[TUNNEL_MAX_PAYLOAD];
    tunnel_dev_connected_t dev = {.name_length = 0, .descriptor = descriptor};

    dev.descriptor_length = 0;
    CHECK(tunnel_dev_connected_encode(&dev, out, sizeof out) == 0); // needs a descriptor
    dev.descriptor_length = TUNNEL_MAX_PAYLOAD - 19;
    CHECK(tunnel_dev_connected_encode(&dev, out, sizeof out) == TUNNEL_MAX_PAYLOAD);
    dev.descriptor_length++;
    CHECK(tunnel_dev_connected_encode(&dev, out, sizeof out) == 0); // one byte over

    tunnel_input_report_t empty = {.dev = 0, .length = 0, .report = NULL};
    CHECK(tunnel_input_report_encode(&empty, out, sizeof out) == 0);

    static char  text[TUNNEL_MAX_LOG_TEXT + 50];
    tunnel_log_t log = {.level = 1, .length = sizeof text, .text = text};
    CHECK(tunnel_log_encode(&log, out, sizeof out) == 1 + TUNNEL_MAX_LOG_TEXT); // cut short
}

// =============================================================================
// Tests: pairing, bonds and settings (§12, §13)
// =============================================================================

static void make_le_bond(bond_record_t *record)
{
    memset(record, 0, sizeof *record);
    record->kind     = BOND_RECORD_LE;
    bond_le_t *le    = &record->as.le;
    le->address_type = 1;
    const uint8_t address[6] = {0xC0, 0x11, 0x22, 0x33, 0x44, 0x55};
    memcpy(le->address, address, sizeof address);
    for (int i = 0; i < 16; i++) {
        le->irk[i] = (uint8_t)i;
        le->ltk[i] = (uint8_t)(0x20 + i);
    }
    for (int i = 0; i < 8; i++) {
        le->rand[i] = (uint8_t)(0x10 + i);
    }
    le->ediv              = 0x1234;
    le->key_size          = 16;
    le->authenticated     = true;
    le->authorized        = false;
    le->secure_connection = true;
}

static void make_classic_bond(bond_record_t *record)
{
    memset(record, 0, sizeof *record);
    record->kind             = BOND_RECORD_CLASSIC;
    const uint8_t address[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};
    memcpy(record->as.classic.address, address, sizeof address);
    record->as.classic.key_type = 7;
    for (int i = 0; i < 16; i++) {
        record->as.classic.link_key[i] = (uint8_t)(0xA0 + i);
    }
}

static void bond_records_encode_to_the_vectors(void)
{
    uint8_t       out[TUNNEL_MAX_PAYLOAD];
    bond_record_t record;

    make_le_bond(&record);
    size_t n = tunnel_bond_record_encode(&record, out, sizeof out);
    CHECK(n == TUNNEL_BOND_LE_LEN && payload_is(out, n, "bond_record_le"));

    make_classic_bond(&record);
    n = tunnel_bond_record_encode(&record, out, sizeof out);
    CHECK(n == TUNNEL_BOND_CLASSIC_LEN && payload_is(out, n, "bond_record_classic"));

    record.kind = BOND_RECORD_IDENTITY; // never sent
    CHECK(tunnel_bond_record_encode(&record, out, sizeof out) == 0);
    make_le_bond(&record);
    CHECK(tunnel_bond_record_encode(&record, out, TUNNEL_BOND_LE_LEN - 1) == 0);
}

static void bond_records_decode_from_the_vectors(void)
{
    bond_record_t expected;
    bond_record_t record;

    const vector_frame_t *f = vector("bond_record_le");
    make_le_bond(&expected);
    memset(&record, 0xEE, sizeof record);
    CHECK(tunnel_bond_record_decode(f->payload, f->payload_length, &record));
    CHECK(record.kind == BOND_RECORD_LE);
    const bond_le_t *a = &record.as.le;
    const bond_le_t *b = &expected.as.le;
    CHECK(a->address_type == b->address_type && memcmp(a->address, b->address, 6) == 0);
    CHECK(memcmp(a->irk, b->irk, 16) == 0 && a->ediv == b->ediv &&
          memcmp(a->rand, b->rand, 8) == 0 && memcmp(a->ltk, b->ltk, 16) == 0);
    CHECK(a->key_size == 16 && a->authenticated && !a->authorized && a->secure_connection);

    f = vector("bond_record_classic");
    make_classic_bond(&expected);
    CHECK(tunnel_bond_record_decode(f->payload, f->payload_length, &record));
    CHECK(record.kind == BOND_RECORD_CLASSIC &&
          memcmp(&record.as.classic, &expected.as.classic, sizeof expected.as.classic) == 0);
}

static void bad_bond_records_are_refused(void)
{
    uint8_t       bytes[TUNNEL_BOND_LE_LEN + 4];
    bond_record_t record;
    const vector_frame_t *le      = vector("bond_record_le");
    const vector_frame_t *classic = vector("bond_record_classic");

    CHECK(!tunnel_bond_record_decode(le->payload, TUNNEL_BOND_LE_LEN - 1, &record));
    CHECK(!tunnel_bond_record_decode(classic->payload, TUNNEL_BOND_CLASSIC_LEN - 1, &record));

    // Longer is fine (later fields).
    memcpy(bytes, le->payload, TUNNEL_BOND_LE_LEN);
    memset(bytes + TUNNEL_BOND_LE_LEN, 0, 4);
    CHECK(tunnel_bond_record_decode(bytes, sizeof bytes, &record));

    struct {
        size_t  at;
        uint8_t value;
    } const le_bad[] = {
        {0, 0}, {0, 3}, {1, 2}, {50, 6}, {50, 17}, {51, 2}, {52, 2}, {53, 2},
    };
    for (size_t i = 0; i < sizeof le_bad / sizeof le_bad[0]; i++) {
        memcpy(bytes, le->payload, TUNNEL_BOND_LE_LEN);
        bytes[le_bad[i].at] = le_bad[i].value;
        CHECK(!tunnel_bond_record_decode(bytes, TUNNEL_BOND_LE_LEN, &record));
    }
    memcpy(bytes, classic->payload, TUNNEL_BOND_CLASSIC_LEN);
    bytes[1] = 1; // Classic has no address type
    CHECK(!tunnel_bond_record_decode(bytes, TUNNEL_BOND_CLASSIC_LEN, &record));
    memcpy(bytes, classic->payload, TUNNEL_BOND_CLASSIC_LEN);
    bytes[8] = 9; // link key type
    CHECK(!tunnel_bond_record_decode(bytes, TUNNEL_BOND_CLASSIC_LEN, &record));
}

static void pairing_messages_match_the_vectors(void)
{
    uint8_t out[TUNNEL_MAX_PAYLOAD];

    tunnel_scan_result_t le = {.transport       = TUNNEL_TRANSPORT_LE,
                               .address_type    = 0,
                               .address         = {0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2},
                               .rssi            = -60,
                               .class_of_device = 0,
                               .appearance      = 0x03C4,
                               .flags           = TUNNEL_SCAN_FLAG_PAIRING_MODE,
                               .name_length     = 4,
                               .name            = "Xbox"};
    size_t n = tunnel_scan_result_encode(&le, out, sizeof out);
    CHECK(payload_is(out, n, "scan_result"));

    tunnel_scan_result_t classic = {.transport       = TUNNEL_TRANSPORT_CLASSIC,
                                    .address         = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1},
                                    .rssi            = TUNNEL_RSSI_UNKNOWN,
                                    .class_of_device = 0x002508,
                                    .flags           = TUNNEL_SCAN_FLAG_PAIRED |
                                             TUNNEL_SCAN_FLAG_PAIRING_MODE,
                                    .name_length = 0,
                                    .name        = ""};
    n = tunnel_scan_result_encode(&classic, out, sizeof out);
    CHECK(n == TUNNEL_SCAN_RESULT_FIXED && payload_is(out, n, "scan_result_classic"));
    classic.name_length = TUNNEL_MAX_NAME + 1;
    CHECK(tunnel_scan_result_encode(&classic, out, sizeof out) == 0);

    tunnel_pair_prompt_t prompt = {.address = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1},
                                   .kind    = TUNNEL_PROMPT_CONFIRM,
                                   .passkey = 123456};
    n = tunnel_pair_prompt_encode(&prompt, out, sizeof out);
    CHECK(payload_is(out, n, "pair_prompt"));

    // PAIR_INPUT has PAIR_PROMPT's layout.
    tunnel_pair_prompt_t input;
    const vector_frame_t *f = vector("pair_prompt");
    CHECK(tunnel_pair_input_decode(f->payload, f->payload_length, &input));
    CHECK(input.kind == 2 && input.passkey == 123456 && input.address[0] == 0x28);
    CHECK(!tunnel_pair_input_decode(f->payload, TUNNEL_PAIR_PROMPT_LEN - 1, &input));

    const uint8_t address[6] = {1, 2, 3, 4, 5, 6};
    CHECK(tunnel_address_status_encode(address, 7, out, sizeof out) == TUNNEL_ADDRESS_STATUS_LEN);
    CHECK(memcmp(out, address, 6) == 0 && out[6] == 7);

    const uint8_t pair_bytes[] = {TUNNEL_TRANSPORT_LE, 1, 0xC0, 0x11, 0x22, 0x33, 0x44, 0x55};
    tunnel_pair_t pair;
    CHECK(tunnel_pair_decode(pair_bytes, sizeof pair_bytes, &pair));
    CHECK(pair.transport == TUNNEL_TRANSPORT_LE && pair.address_type == 1 &&
          pair.address[5] == 0x55);
    CHECK(!tunnel_pair_decode(pair_bytes, sizeof pair_bytes - 1, &pair));
    const uint8_t bad_transport[] = {3, 0, 1, 2, 3, 4, 5, 6};
    CHECK(!tunnel_pair_decode(bad_transport, sizeof bad_transport, &pair));
}

static void settings_lists_read_and_write(void)
{
    const vector_frame_t *f = vector("node_settings");
    CHECK(tunnel_settings_valid(f->payload, f->payload_length));
    CHECK(tunnel_settings_valid(f->payload, 0)); // an empty list
    CHECK(!tunnel_settings_valid(f->payload, f->payload_length - 1)); // last value cut off
    CHECK(!tunnel_settings_valid(f->payload, 1));                     // a key without a length

    tunnel_settings_reader_t reader;
    uint8_t                  key;
    uint8_t                  length;
    const uint8_t           *value;
    tunnel_settings_start(&reader, f->payload, f->payload_length);
    CHECK(tunnel_settings_next(&reader, &key, &length, &value));
    CHECK(key == TUNNEL_SETTING_MAX_DEVICES && length == 1 && value[0] == 4);
    CHECK(tunnel_settings_next(&reader, &key, &length, &value));
    CHECK(key == TUNNEL_SETTING_STATUS_LIGHT && length == 1 && value[0] == 1);
    CHECK(!tunnel_settings_next(&reader, &key, &length, &value));

    // An action with no value.
    const uint8_t restart[] = {TUNNEL_ACTION_RESTART, 0};
    tunnel_settings_start(&reader, restart, sizeof restart);
    CHECK(tunnel_settings_next(&reader, &key, &length, &value));
    CHECK(key == TUNNEL_ACTION_RESTART && length == 0);

    uint8_t out[6];
    size_t  used = 0;
    uint8_t four = 4;
    uint8_t one  = 1;
    CHECK(tunnel_settings_put(out, sizeof out, &used, TUNNEL_SETTING_MAX_DEVICES, &four, 1));
    CHECK(tunnel_settings_put(out, sizeof out, &used, TUNNEL_SETTING_STATUS_LIGHT, &one, 1));
    CHECK(payload_is(out, used, "node_settings"));
    CHECK(!tunnel_settings_put(out, sizeof out, &used, 3, &one, 1)); // full
    CHECK(used == 6);
}

static void identity_messages_match_the_vectors(void)
{
    uint8_t out[TUNNEL_MAX_PAYLOAD];

    tunnel_identity_t identity = {.active  = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1},
                                  .factory = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA9},
                                  .flags   = TUNNEL_IDENTITY_FLAG_IMPORTED |
                                           TUNNEL_IDENTITY_FLAG_KEYS_READY,
                                  .bonds = 4};
    size_t n = tunnel_identity_encode(&identity, out, sizeof out);
    CHECK(n == TUNNEL_IDENTITY_LEN && payload_is(out, n, "identity"));
    CHECK(tunnel_identity_encode(&identity, out, TUNNEL_IDENTITY_LEN - 1) == 0);

    bond_identity_t keys = {.address = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1}};
    for (int i = 0; i < 16; i++) {
        keys.ir[i] = (uint8_t)i;
        keys.er[i] = (uint8_t)(0x10 + i);
    }
    n = tunnel_identity_record_encode(&keys, out, sizeof out);
    CHECK(n == TUNNEL_IDENTITY_RECORD_LEN && payload_is(out, n, "identity_record"));

    // IDENTITY_PUSH carries IDENTITY_RECORD's layout.
    const vector_frame_t *f = vector("identity_push");
    bond_identity_t       pushed;
    CHECK(tunnel_identity_record_decode(f->payload, f->payload_length, &pushed));
    CHECK(memcmp(&pushed, &keys, sizeof keys) == 0);
    CHECK(!tunnel_identity_record_decode(f->payload, TUNNEL_IDENTITY_RECORD_LEN - 1, &pushed));
    uint8_t zero_address[TUNNEL_IDENTITY_RECORD_LEN];
    memcpy(zero_address, f->payload, sizeof zero_address);
    memset(zero_address, 0, TUNNEL_ADDRESS_LEN);
    CHECK(!tunnel_identity_record_decode(zero_address, sizeof zero_address, &pushed));

    CHECK(vector("identity_get")->payload_length == 0);
    f = vector("identity_pushed");
    CHECK(f->payload_length == 1 && f->payload[0] == TUNNEL_IDENTITY_STORED);
}

static void room_messages_match_the_vectors(void)
{
    uint8_t       out[TUNNEL_MAX_PAYLOAD];
    const uint8_t xbox[6] = {0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2};
    const uint8_t pad[6]  = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};

    uint8_t mode = 0;
    const vector_frame_t *f = vector("arbitration");
    CHECK(tunnel_arbitration_decode(f->payload, f->payload_length, &mode));
    CHECK(mode == TUNNEL_ARBITRATION_SERVICE);
    CHECK(!tunnel_arbitration_decode(f->payload, 0, &mode));
    const uint8_t mode_two = 2;
    CHECK(!tunnel_arbitration_decode(&mode_two, 1, &mode));

    tunnel_adv_seen_t seen = {.address_type = 0, .rssi = -58, .kind = TUNNEL_ADV_DIRECTED,
                              .flags = TUNNEL_ADV_FLAG_BONDED};
    memcpy(seen.address, xbox, 6);
    size_t n = tunnel_adv_seen_encode(&seen, out, sizeof out);
    CHECK(n == TUNNEL_ADV_SEEN_LEN && payload_is(out, n, "adv_seen"));
    CHECK(tunnel_adv_seen_encode(&seen, out, TUNNEL_ADV_SEEN_LEN - 1) == 0);

    tunnel_connect_t device;
    f = vector("connect");
    CHECK(tunnel_connect_decode(f->payload, f->payload_length, &device));
    CHECK(device.address_type == 0 && memcmp(device.address, xbox, 6) == 0);
    CHECK(!tunnel_connect_decode(f->payload, TUNNEL_CONNECT_LEN - 1, &device));

    n = tunnel_connect_failed_encode(&device, TUNNEL_CONNECT_TIMED_OUT, out, sizeof out);
    CHECK(n == TUNNEL_CONNECT_FAILED_LEN && payload_is(out, n, "connect_failed"));

    tunnel_link_signal_t weak = {.transport = TUNNEL_TRANSPORT_CLASSIC, .rssi = -88, .seconds = 10};
    memcpy(weak.address, pad, 6);
    n = tunnel_link_signal_encode(&weak, out, sizeof out);
    CHECK(n == TUNNEL_LINK_SIGNAL_LEN && payload_is(out, n, "link_weak"));

    tunnel_link_signal_t handoff = {.transport = TUNNEL_TRANSPORT_LE, .rssi = -82, .seconds = 30};
    memcpy(handoff.address, xbox, 6);
    n = tunnel_link_signal_encode(&handoff, out, sizeof out);
    CHECK(n == TUNNEL_LINK_SIGNAL_LEN && payload_is(out, n, "handoff"));

    // NODE_SETTINGS with the §14 keys, as the node lists them.
    const uint8_t values[][2] = {
        {TUNNEL_SETTING_MAX_DEVICES, 8},          {TUNNEL_SETTING_STATUS_LIGHT, 1},
        {TUNNEL_SETTING_WEAK_BELOW, (uint8_t)-85}, {TUNNEL_SETTING_REFUSE_FOR, 10},
        {TUNNEL_SETTING_HANDOFF_BELOW, (uint8_t)-80}, {TUNNEL_SETTING_HANDOFF_FOR, 3},
        {TUNNEL_SETTING_HANDOFF_COOL, 30},
    };
    size_t used = 0;
    for (size_t i = 0; i < sizeof values / sizeof values[0]; i++) {
        CHECK(tunnel_settings_put(out, sizeof out, &used, values[i][0], &values[i][1], 1));
    }
    CHECK(payload_is(out, used, "node_settings_room"));
}

// Moving by device type (firmware 0.11.18): each device's own choice, the
// kinds key and a quiet status light.
static void sound_matches_the_vectors(void)
{
    uint8_t               out[32];
    tunnel_audio_format_t format = {.dev         = 2,
                                    .codec       = 0,
                                    .rate        = 48000,
                                    .channels    = 3,
                                    .blocks      = 16,
                                    .subbands    = 8,
                                    .allocation  = 0,
                                    .bitpool_min = 2,
                                    .bitpool_max = 53,
                                    .max_payload = 1005,
                                    .volume      = 90};
    size_t                n      = tunnel_audio_format_encode(&format, out, sizeof out);
    CHECK(n == TUNNEL_AUDIO_FORMAT_LEN && payload_is(out, n, "audio_format"));
    CHECK(tunnel_audio_format_encode(&format, out, TUNNEL_AUDIO_FORMAT_LEN - 1) == 0);
    tunnel_audio_status_t status = {
        .dev = 2, .state = 2, .waiting_ms = 58, .missing = 1, .late = 2, .empty = 3};
    n = tunnel_audio_status_encode(&status, out, sizeof out);
    CHECK(n == TUNNEL_AUDIO_STATUS_LEN && payload_is(out, n, "audio_status"));

    const vector_frame_t *f       = vector("audio_play");
    uint8_t               dev     = 0;
    bool                  playing = false;
    uint16_t              keep    = 0;
    CHECK(tunnel_audio_play_decode(f->payload, f->payload_length, &dev, &playing, &keep));
    CHECK(dev == 2 && playing && keep == 60);
    CHECK(!tunnel_audio_play_decode(f->payload, f->payload_length - 1, &dev, &playing, &keep));

    f = vector("audio_data");
    tunnel_audio_data_t data;
    CHECK(tunnel_audio_data_decode(f->payload, f->payload_length, &data));
    CHECK(data.dev == 2 && data.number == 0x0102 && data.frames == 2 && data.length == 8);
    CHECK(data.data[7] == 0x01);
    CHECK(!tunnel_audio_data_decode(f->payload, f->payload_length - 1, &data)); // uneven
    CHECK(!tunnel_audio_data_decode(f->payload, TUNNEL_AUDIO_DATA_FIXED, &data));

    f = vector("pair_audio");
    tunnel_pair_t pair;
    CHECK(tunnel_pair_decode(f->payload, f->payload_length, &pair) && pair.audio);
    CHECK(tunnel_pair_decode(f->payload, f->payload_length - 1, &pair) && !pair.audio);
}

static void handoff_overrides_match_the_vectors(void)
{
    uint8_t                   out[TUNNEL_MAX_PAYLOAD];
    const uint8_t             xbox[6] = {0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2};
    const uint8_t             pad[6]  = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};
    tunnel_handoff_override_t entries[TUNNEL_MAX_HANDOFF_OVERRIDES];
    uint8_t                   count = 0;

    const vector_frame_t *f = vector("handoff_overrides");
    CHECK(f->type == TUNNEL_TYPE_HANDOFF_OVERRIDES);
    CHECK(tunnel_handoff_overrides_decode(f->payload, f->payload_length, entries, &count));
    CHECK(count == 2);
    CHECK(memcmp(entries[0].address, xbox, 6) == 0 && entries[0].choice == 1);
    CHECK(memcmp(entries[1].address, pad, 6) == 0 && entries[1].choice == 2);
    size_t n = tunnel_handoff_overrides_encode(entries, count, out, sizeof out);
    CHECK(n == 15 && payload_is(out, n, "handoff_overrides"));
    CHECK(tunnel_handoff_overrides_encode(entries, count, out, 14) == 0);

    // Cut short, or no count at all: refused, nothing filled.
    count = 9;
    CHECK(!tunnel_handoff_overrides_decode(f->payload, f->payload_length - 1, entries, &count));
    CHECK(!tunnel_handoff_overrides_decode(f->payload, 0, entries, &count));
    CHECK(count == 9);
    // Longer than its count: the extra bytes are ignored (§4).
    uint8_t longer[20] = {0};
    memcpy(longer, f->payload, f->payload_length);
    CHECK(tunnel_handoff_overrides_decode(longer, sizeof longer, entries, &count) && count == 2);

    f = vector("handoff_overrides_empty");
    CHECK(tunnel_handoff_overrides_decode(f->payload, f->payload_length, entries, &count));
    CHECK(count == 0);
    CHECK(tunnel_handoff_overrides_encode(entries, 0, out, sizeof out) == 1 && out[0] == 0);

    // The most a node keeps, and one more.
    static uint8_t full[1 + (TUNNEL_MAX_HANDOFF_OVERRIDES + 1) * TUNNEL_HANDOFF_OVERRIDE_LEN];
    full[0] = TUNNEL_MAX_HANDOFF_OVERRIDES;
    CHECK(tunnel_handoff_overrides_decode(full, sizeof full, entries, &count));
    CHECK(count == TUNNEL_MAX_HANDOFF_OVERRIDES);
    full[0] = TUNNEL_MAX_HANDOFF_OVERRIDES + 1;
    CHECK(!tunnel_handoff_overrides_decode(full, sizeof full, entries, &count));
    CHECK(tunnel_handoff_overrides_encode(entries, TUNNEL_MAX_HANDOFF_OVERRIDES + 1, out,
                                          sizeof out) == 0);

    const uint8_t values[][2] = {
        {TUNNEL_SETTING_STATUS_LIGHT, TUNNEL_LIGHT_QUIET},
        {TUNNEL_SETTING_HANDOFF_KINDS, 0x05},
    };
    size_t used = 0;
    for (size_t i = 0; i < sizeof values / sizeof values[0]; i++) {
        CHECK(tunnel_settings_put(out, sizeof out, &used, values[i][0], &values[i][1], 1));
    }
    CHECK(payload_is(out, used, "node_settings_kinds"));
}

static void unknown_device_messages_match_the_vectors(void)
{
    uint8_t       out[TUNNEL_MAX_PAYLOAD];
    const uint8_t pad[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};

    static const char name[] = "Pro Controller";
    tunnel_unknown_device_t device = {.transport       = TUNNEL_TRANSPORT_CLASSIC,
                                      .class_of_device = 0x002508,
                                      .seconds         = TUNNEL_UNKNOWN_HOLD_SECONDS,
                                      .name_length     = sizeof name - 1,
                                      .name            = name};
    memcpy(device.address, pad, 6);
    size_t n = tunnel_unknown_device_encode(&device, out, sizeof out);
    CHECK(n == TUNNEL_UNKNOWN_DEVICE_FIXED + sizeof name - 1 && payload_is(out, n, "unknown_device"));
    CHECK(tunnel_unknown_device_encode(&device, out, n - 1) == 0); // doesn't fit
    device.name_length = TUNNEL_MAX_NAME + 1;
    CHECK(tunnel_unknown_device_encode(&device, out, sizeof out) == 0); // name too long

    tunnel_unknown_device_t le = {.transport    = TUNNEL_TRANSPORT_LE,
                                  .address_type = 1,
                                  .address      = {0xC0, 0x11, 0x22, 0x33, 0x44, 0x55},
                                  .seconds      = 20};
    n = tunnel_unknown_device_encode(&le, out, sizeof out);
    CHECK(n == TUNNEL_UNKNOWN_DEVICE_FIXED && payload_is(out, n, "unknown_device_le"));

    const vector_frame_t *f = vector("unknown_answer");
    uint8_t               address[6];
    uint8_t               answer = 0xFF;
    CHECK(tunnel_unknown_answer_decode(f->payload, f->payload_length, address, &answer));
    CHECK(memcmp(address, pad, 6) == 0 && answer == TUNNEL_UNKNOWN_ALLOW);
    CHECK(!tunnel_unknown_answer_decode(f->payload, TUNNEL_UNKNOWN_ANSWER_LEN - 1, address, &answer));
    uint8_t bad[TUNNEL_UNKNOWN_ANSWER_LEN];
    memcpy(bad, f->payload, sizeof bad);
    bad[6] = 2;
    CHECK(!tunnel_unknown_answer_decode(bad, sizeof bad, address, &answer));

    // NODE_SETTINGS with the §17 keys.
    const uint8_t values[][2] = {
        {TUNNEL_SETTING_BOOTSEL_PAIRING, 1},
        {TUNNEL_SETTING_UNKNOWN_DEVICES, TUNNEL_UNKNOWN_DEVICES_ASK},
    };
    size_t used = 0;
    for (size_t i = 0; i < sizeof values / sizeof values[0]; i++) {
        CHECK(tunnel_settings_put(out, sizeof out, &used, values[i][0], &values[i][1], 1));
    }
    CHECK(payload_is(out, used, "node_settings_pairing"));
}

// =============================================================================
// Entry point
// =============================================================================

static void node_board_encodes_features_and_name(void)
{
    uint8_t out[TUNNEL_MAX_PAYLOAD];
    size_t  n = tunnel_node_board_encode(TUNNEL_BOARD_UPDATES, "pico2_w", NULL, out, sizeof out);
    CHECK(n == 9);
    CHECK(out[0] == 0x01 && out[1] == 7 && memcmp(out + 2, "pico2_w", 7) == 0);
    n = tunnel_node_board_encode(0, "pico_w", NULL, out, sizeof out);
    CHECK(n == 8 && out[0] == 0 && out[1] == 6);
    CHECK(tunnel_node_board_encode(0, "pico_w", NULL, out, 4) == 0); // doesn't fit
    // With the serial number (firmware 0.11.26), as the service decodes it.
    n = tunnel_node_board_encode(0, "esp32_atom_u", "E53264B708000190", out, sizeof out);
    CHECK(n == 2 + 12 + 1 + 16 && out[14] == 16 && memcmp(out + 15, "E53264B708000190", 16) == 0);
}

// Offers `length` bytes one at a time, as from a serial line; returns the frames found.
static int frames_from_bytes(tunnel_reader_t *reader, const uint8_t *data, size_t length)
{
    int            found = 0;
    tunnel_frame_t frame;
    for (size_t i = 0; i < length; i++) {
        CHECK(tunnel_reader_add(reader, &data[i], 1) == 1);
        while (tunnel_reader_next(reader, &frame)) {
            found++;
        }
    }
    return found;
}

static size_t ping_stream(uint8_t *out, size_t size, int count)
{
    static const uint8_t cookie[4] = {1, 2, 3, 4};
    size_t               used      = 0;
    for (int i = 0; i < count; i++) {
        tunnel_frame_t ping = {
            .type = TUNNEL_TYPE_PING, .seq = (uint16_t)i, .length = 4, .payload = cookie};
        used += tunnel_frame_encode(&ping, out + used, size - used);
    }
    return used;
}

static void every_frame_behind_a_damaged_length_is_found(void)
{
    static tunnel_reader_t reader;
    uint8_t                stream[12 * (TUNNEL_OVERHEAD + 4)];
    size_t                 length = ping_stream(stream, sizeof stream, 12);
    stream[6]                     = 100; // the first frame claims to reach into the seventh
    tunnel_reader_init(&reader);
    CHECK(frames_from_bytes(&reader, stream, length) == 11);
    CHECK(tunnel_reader_waiting(&reader) == 0);
}

static void giving_up_finds_the_frames_behind(void)
{
    static tunnel_reader_t reader;
    uint8_t                stream[3 * (TUNNEL_OVERHEAD + 4)];
    size_t                 length = ping_stream(stream, sizeof stream, 3);
    stream[7]                     = 4; // over 1000 bytes: they never come
    tunnel_reader_init(&reader);
    CHECK(frames_from_bytes(&reader, stream, length) == 0);
    CHECK(tunnel_reader_waiting(&reader) == length);
    int            found = 0;
    tunnel_frame_t frame;
    while (tunnel_reader_waiting(&reader) > 0) {
        tunnel_reader_give_up(&reader);
        while (tunnel_reader_next(&reader, &frame)) {
            CHECK(frame.seq == found + 1);
            found++;
        }
    }
    CHECK(found == 2);
    CHECK(reader.discarded == TUNNEL_OVERHEAD + 4);
    tunnel_reader_give_up(&reader); // nothing held: nothing happens
    CHECK(reader.used == 0 && reader.discarded == TUNNEL_OVERHEAD + 4);
}

static void taken_frames_are_wiped(void)
{
    static tunnel_reader_t reader;
    static const uint8_t   zeros[TUNNEL_MAX_FRAME];
    uint8_t                stream[2 * (TUNNEL_OVERHEAD + 4)];
    size_t                 length = ping_stream(stream, sizeof stream, 2);
    memset(&reader, 0, sizeof reader);
    CHECK(tunnel_reader_add(&reader, stream, length) == length);
    tunnel_frame_t frame;
    while (tunnel_reader_next(&reader, &frame)) {
    }
    CHECK(memcmp(reader.buffer, zeros, sizeof zeros) == 0);
}

static int  fed_count;
static bool fed_in_order;

static void on_fed_frame(const tunnel_frame_t *frame)
{
    fed_in_order = fed_in_order && frame->type == TUNNEL_TYPE_PING && frame->length == 4 &&
                   frame->seq == fed_count;
    fed_count++;
}

// More than the reader holds at once, in pieces of several sizes, with junk
// in front.
static void every_frame_in_the_fed_bytes_is_taken_in_order(void)
{
    enum { PINGS = 3 * TUNNEL_MAX_FRAME / (TUNNEL_OVERHEAD + 4) };
    static uint8_t         stream[5 + PINGS * (TUNNEL_OVERHEAD + 4)];
    static tunnel_reader_t reader;
    static const size_t    PIECES[] = {1, 7, 64, 1000, sizeof stream};
    memset(stream, TUNNEL_MAGIC_0, 5);
    size_t length = 5 + ping_stream(stream + 5, sizeof stream - 5, PINGS);
    CHECK(length > 2 * sizeof reader.buffer);
    for (size_t i = 0; i < sizeof PIECES / sizeof PIECES[0]; i++) {
        tunnel_reader_init(&reader);
        fed_count    = 0;
        fed_in_order = true;
        for (size_t at = 0; at < length; at += PIECES[i]) {
            size_t left = length - at;
            tunnel_reader_feed(&reader, &stream[at], left < PIECES[i] ? left : PIECES[i],
                               &on_fed_frame);
        }
        CHECK(fed_count == PINGS && fed_in_order);
        CHECK(tunnel_reader_waiting(&reader) == 0);
    }
}

int main(void)
{
    load_vectors();
    printf("%zu frame and %zu stream vectors\n", vector_frame_count, vector_stream_count);
    CHECK(vector_frame_count >= 12 && vector_stream_count >= 7);

    RUN_TEST(crc_matches_the_check_value);
    RUN_TEST(frames_encode_to_the_vectors);
    RUN_TEST(frames_decode_whole_and_byte_by_byte);
    RUN_TEST(streams_give_the_expected_frames);
    RUN_TEST(encode_refuses_what_breaks_the_limits);
    RUN_TEST(node_board_encodes_features_and_name);
    RUN_TEST(junk_is_counted);
    RUN_TEST(every_frame_behind_a_damaged_length_is_found);
    RUN_TEST(giving_up_finds_the_frames_behind);
    RUN_TEST(taken_frames_are_wiped);
    RUN_TEST(every_frame_in_the_fed_bytes_is_taken_in_order);
    RUN_TEST(node_messages_encode_to_the_vectors);
    RUN_TEST(received_messages_decode_from_the_vectors);
    RUN_TEST(short_payloads_are_refused);
    RUN_TEST(encoders_enforce_message_limits);
    RUN_TEST(bond_records_encode_to_the_vectors);
    RUN_TEST(bond_records_decode_from_the_vectors);
    RUN_TEST(bad_bond_records_are_refused);
    RUN_TEST(pairing_messages_match_the_vectors);
    RUN_TEST(settings_lists_read_and_write);
    RUN_TEST(identity_messages_match_the_vectors);
    RUN_TEST(room_messages_match_the_vectors);
    RUN_TEST(sound_matches_the_vectors);
    RUN_TEST(handoff_overrides_match_the_vectors);
    RUN_TEST(unknown_device_messages_match_the_vectors);
    return test_harness_summary();
}
