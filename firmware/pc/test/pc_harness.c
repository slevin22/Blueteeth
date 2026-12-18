/*
 * Test harness for the PC node's tunnel variant (firmware/pc, built with BLUETEETH_PC_TUNNEL).
 *
 * Starts the node program as a child, as the service will: frames to its standard input, frames from its standard
 * output. It stands in for the service with the frames in protocol/vectors.txt and checks what comes back against
 * protocol/tunnel.md. It has its own frame reader and checksum (none of the node's code), which it first checks
 * against the same vectors.
 *
 *   blueteeth-pc-harness [--no-radio] [--node-text] [--board <name>] [--vectors <file>]
 *                        <node program> [node arguments...]
 *
 * One line per check: "PASS <name>" or "FAIL <name>: <why>". Ends with 0 when all passed, 1 when any failed, 2 when
 * its own arguments are wrong.
 *
 * Nothing the node sends is printed, only frame types, lengths and counts: NODE_BOARD's serial and IDENTITY hold
 * the adapter's address. The node's own text is thrown away unless --node-text asks for it.
 */

// =============================================================================
// Includes
// =============================================================================

#include <Windows.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    // protocol/tunnel.md §2
    HARNESS_MAGIC_0     = 0x52,
    HARNESS_MAGIC_1     = 0x4D,
    HARNESS_HEADER      = 12,
    HARNESS_CRC_SIZE    = 2,
    HARNESS_MAX_PAYLOAD = 2048,
    HARNESS_MAX_FRAME   = HARNESS_HEADER + HARNESS_MAX_PAYLOAD + HARNESS_CRC_SIZE,
    HARNESS_CRC_START   = 0xFFFF,
    HARNESS_CRC_POLY    = 0x1021,

    // Message types (§4, §10, §13, §15)
    HARNESS_TYPE_HELLO           = 0x01,
    HARNESS_TYPE_PONG            = 0x21,
    HARNESS_TYPE_ERROR           = 0x23,
    HARNESS_TYPE_NODE_BOARD      = 0x25,
    HARNESS_TYPE_IDENTITY        = 0x46,
    HARNESS_TYPE_BLUETOOTH_STATE = 0x7E,
    HARNESS_TYPE_NODE_SETTINGS   = 0x7F,

    HARNESS_HELLO_SIZE        = 8,
    HARNESS_PONG_SIZE         = 8,
    HARNESS_ERROR_SIZE        = 4,
    HARNESS_IDENTITY_SIZE     = 14,
    HARNESS_ERROR_UNKNOWN     = 1,
    HARNESS_BOARD_UPDATES     = 0x01, // NODE_BOARD features, bit 0
    HARNESS_BOARD_NAME_MAX    = 64,
    HARNESS_BOARD_SERIAL_MAX  = 32,

    // NODE_SETTINGS keys (§13)
    HARNESS_KEY_MAX_DEVICES  = 0x01,
    HARNESS_KEY_STATUS_LIGHT = 0x02, // the three a PC node has no use for
    HARNESS_KEY_BOOTSEL      = 0x09,
    HARNESS_KEY_FIND_SERVICE = 0x0B,
    HARNESS_KEY_FIRST_ACTION = 0x80,
    HARNESS_KEY_RESTART      = 0x81,

    // The node's exit codes (firmware/pc/README.md)
    HARNESS_EXIT_USAGE   = 2,
    HARNESS_EXIT_SERVICE = 7,
    HARNESS_EXIT_RESTART = 8,

    // Times. The node's link starts when its radio is up (it allows itself 30 s) or 5 s after the start without it.
    HARNESS_QUIET_MS       = 1000,  // nothing may be sent before the first frame arrives
    HARNESS_FIRST_FRAME_MS = 40000,
    HARNESS_ANSWER_MS      = 5000,
    HARNESS_EXIT_MS        = 15000, // the radio is switched off first (the node allows itself 8 s)
    HARNESS_USAGE_EXIT_MS  = 10000,
    HARNESS_BETWEEN_MS     = 1000,  // between two starts on the same adapter
    HARNESS_POLL_MS        = 10,

    HARNESS_LINE_MAX       = 20000, // the longest line in vectors.txt is two frames of the largest size, in hex
    HARNESS_NAME_MAX       = 48,
    HARNESS_VECTORS_MAX    = 128,
    HARNESS_STREAM_NAMES   = 8,
    HARNESS_READ_CHUNK     = 4096,
    HARNESS_COMMAND_MAX    = 8192,
    HARNESS_EXTRA_MAX      = 4,
    HARNESS_CHECKS_MAX     = 64,
    HARNESS_NO_FRAME       = -1,
};

#define HARNESS_SERIAL_PREFIX "5043" // "PC" in hex: how a PC node's serial starts (pc_main.c)
#define HARNESS_PEER_PREFIX   "RC"   // computers' serials start so; a node's must not (plan §3)
#define HARNESS_DEFAULT_BOARD "pc"

#ifndef HARNESS_VECTORS_FILE
#define HARNESS_VECTORS_FILE "protocol/vectors.txt"
#endif

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    uint8_t  type;
    uint16_t seq;
    uint16_t length;
    uint32_t timestamp;
    size_t   payload_at; // where its payload starts in the stream's bytes
} harness_frame_t;

// Everything read from one source, and the frames found in it by the rules of §3.
typedef struct {
    uint8_t         *bytes;
    size_t           used;
    size_t           room;
    size_t           parsed;  // bytes before this are done with
    size_t           outside; // bytes that were in no frame
    harness_frame_t *frames;
    size_t           count;
    size_t           frames_room;
} harness_stream_t;

typedef struct {
    char     name[HARNESS_NAME_MAX];
    uint8_t  type;
    uint16_t seq;
    uint32_t timestamp;
    uint8_t *payload;
    size_t   payload_length;
    uint8_t *frame;
    size_t   frame_length;
} harness_vector_t;

// One start of the node program.
typedef struct {
    HANDLE           process;
    HANDLE           to_node;
    HANDLE           from_node;
    bool             output_closed; // the node's standard output has ended
    harness_stream_t stream;
} harness_run_t;

static harness_vector_t harness_vectors[HARNESS_VECTORS_MAX];
static int              harness_vector_count;

static const char  *harness_node_path;
static char       **harness_node_arguments;
static int          harness_node_argument_count;
static bool         harness_node_text;
static const char  *harness_board = HARNESS_DEFAULT_BOARD;
static uint16_t     harness_seq   = 100; // for frames made here; the node doesn't look at it

static int         harness_passed;
static int         harness_failed;
static const char *harness_reported[HARNESS_CHECKS_MAX]; // the checks of the part being run that have a line
static int         harness_reported_count;

// =============================================================================
// Helpers: results
// =============================================================================

static void harness_part_begin(void)
{
    harness_reported_count = 0;
}

// Prints the check's one line. `why` (and its arguments) is used only for a failure.
static bool harness_check(bool ok, const char *name, const char *why, ...)
{
    if (harness_reported_count < HARNESS_CHECKS_MAX) {
        harness_reported[harness_reported_count++] = name;
    }
    if (ok) {
        harness_passed++;
        printf("PASS %s\n", name);
        return true;
    }
    harness_failed++;
    printf("FAIL %s: ", name);
    va_list arguments;
    va_start(arguments, why);
    vprintf(why, arguments);
    va_end(arguments);
    printf("\n");
    return false;
}

// Every check of a part gets a line, also those an earlier failure kept from running.
static void harness_part_end(const char *const names[], int count)
{
    for (int i = 0; i < count; i++) {
        bool reported = false;
        for (int j = 0; j < harness_reported_count; j++) {
            reported = reported || strcmp(harness_reported[j], names[i]) == 0;
        }
        if (!reported) {
            harness_failed++;
            printf("FAIL %s: not run, an earlier step failed\n", names[i]);
        }
    }
}

// =============================================================================
// Helpers: frames (protocol/tunnel.md §2 and §3)
// =============================================================================

// CRC-16/CCITT-FALSE (§2.3).
static uint16_t harness_crc(const uint8_t *data, size_t length)
{
    uint16_t crc = HARNESS_CRC_START;
    for (size_t i = 0; i < length; i++) {
        crc = (uint16_t)(crc ^ ((uint16_t)data[i] << 8));
        for (int bit = 0; bit < 8; bit++) {
            crc = (crc & 0x8000) ? (uint16_t)((crc << 1) ^ HARNESS_CRC_POLY) : (uint16_t)(crc << 1);
        }
    }
    return crc;
}

static uint16_t harness_read_16(const uint8_t *at)
{
    return (uint16_t)(at[0] | (at[1] << 8));
}

static uint32_t harness_read_32(const uint8_t *at)
{
    return (uint32_t)at[0] | ((uint32_t)at[1] << 8) | ((uint32_t)at[2] << 16) | ((uint32_t)at[3] << 24);
}

// Returns the frame's size; `out` holds at least HARNESS_MAX_FRAME bytes.
static size_t harness_encode(uint8_t type, uint16_t seq, uint32_t timestamp, const uint8_t *payload, size_t length,
                             uint8_t *out)
{
    out[0]  = HARNESS_MAGIC_0;
    out[1]  = HARNESS_MAGIC_1;
    out[2]  = type;
    out[3]  = 0;
    out[4]  = (uint8_t)seq;
    out[5]  = (uint8_t)(seq >> 8);
    out[6]  = (uint8_t)length;
    out[7]  = (uint8_t)(length >> 8);
    out[8]  = (uint8_t)timestamp;
    out[9]  = (uint8_t)(timestamp >> 8);
    out[10] = (uint8_t)(timestamp >> 16);
    out[11] = (uint8_t)(timestamp >> 24);
    if (length > 0) {
        memcpy(&out[HARNESS_HEADER], payload, length);
    }
    uint16_t crc                  = harness_crc(out, HARNESS_HEADER + length);
    out[HARNESS_HEADER + length]     = (uint8_t)crc;
    out[HARNESS_HEADER + length + 1] = (uint8_t)(crc >> 8);
    return HARNESS_HEADER + length + HARNESS_CRC_SIZE;
}

static void harness_stream_free(harness_stream_t *stream)
{
    free(stream->bytes);
    free(stream->frames);
    memset(stream, 0, sizeof *stream);
}

// Finds the frames in what has been added so far. A byte that can be in no frame is counted and passed over; the
// start of what may still become a frame is left for the next call.
static void harness_stream_parse(harness_stream_t *stream)
{
    for (;;) {
        const uint8_t *at   = &stream->bytes[stream->parsed];
        size_t         have = stream->used - stream->parsed;
        if (have == 0) {
            return;
        }
        if (at[0] != HARNESS_MAGIC_0 || (have >= 2 && at[1] != HARNESS_MAGIC_1)) {
            stream->parsed++;
            stream->outside++;
            continue;
        }
        if (have < HARNESS_HEADER) {
            return;
        }
        size_t length = harness_read_16(&at[6]);
        if (length > HARNESS_MAX_PAYLOAD) {
            stream->parsed++;
            stream->outside++;
            continue;
        }
        size_t size = HARNESS_HEADER + length + HARNESS_CRC_SIZE;
        if (have < size) {
            return;
        }
        if (harness_crc(at, HARNESS_HEADER + length) != harness_read_16(&at[HARNESS_HEADER + length])) {
            stream->parsed++;
            stream->outside++;
            continue;
        }
        if (stream->count == stream->frames_room) {
            stream->frames_room = stream->frames_room ? stream->frames_room * 2 : 64;
            stream->frames      = realloc(stream->frames, stream->frames_room * sizeof *stream->frames);
            if (stream->frames == NULL) {
                printf("out of memory\n");
                exit(1);
            }
        }
        harness_frame_t *frame = &stream->frames[stream->count++];
        frame->type            = at[2];
        frame->seq             = harness_read_16(&at[4]);
        frame->length          = (uint16_t)length;
        frame->timestamp       = harness_read_32(&at[8]);
        frame->payload_at      = stream->parsed + HARNESS_HEADER;
        stream->parsed += size;
    }
}

static void harness_stream_add(harness_stream_t *stream, const uint8_t *data, size_t length)
{
    if (stream->used + length > stream->room) {
        stream->room  = (stream->used + length) * 2;
        stream->bytes = realloc(stream->bytes, stream->room);
        if (stream->bytes == NULL) {
            printf("out of memory\n");
            exit(1);
        }
    }
    memcpy(&stream->bytes[stream->used], data, length);
    stream->used += length;
    harness_stream_parse(stream);
}

// Bytes in no frame, counting what is left over as the start of a frame that never came.
static size_t harness_stream_outside(const harness_stream_t *stream)
{
    return stream->outside + (stream->used - stream->parsed);
}

static const uint8_t *harness_payload(const harness_stream_t *stream, int index)
{
    return &stream->bytes[stream->frames[index].payload_at];
}

// =============================================================================
// Helpers: protocol/vectors.txt
// =============================================================================

static int harness_hex_digit(char c)
{
    if (c >= '0' && c <= '9') {
        return c - '0';
    }
    if (c >= 'a' && c <= 'f') {
        return c - 'a' + 10;
    }
    if (c >= 'A' && c <= 'F') {
        return c - 'A' + 10;
    }
    return -1;
}

// Hex text to bytes ("-" is none). Returns false for anything else; the caller frees `*out`.
static bool harness_hex(const char *text, uint8_t **out, size_t *length)
{
    size_t digits = strlen(text);
    *out          = NULL;
    *length       = 0;
    if (strcmp(text, "-") == 0) {
        return true;
    }
    if (digits % 2 != 0) {
        return false;
    }
    *out = malloc(digits / 2 + 1);
    if (*out == NULL) {
        return false;
    }
    for (size_t i = 0; i < digits; i += 2) {
        int high = harness_hex_digit(text[i]);
        int low  = harness_hex_digit(text[i + 1]);
        if (high < 0 || low < 0) {
            free(*out);
            *out = NULL;
            return false;
        }
        (*out)[i / 2] = (uint8_t)(high << 4 | low);
    }
    *length = digits / 2;
    return true;
}

static const harness_vector_t *harness_vector(const char *name)
{
    for (int i = 0; i < harness_vector_count; i++) {
        if (strcmp(harness_vectors[i].name, name) == 0) {
            return &harness_vectors[i];
        }
    }
    return NULL;
}

// A "frame" line: this reader finds exactly that frame in its bytes, and this encoder makes the same bytes.
static bool harness_vector_frame_ok(const harness_vector_t *vector)
{
    harness_stream_t stream = {0};
    uint8_t          made[HARNESS_MAX_FRAME];
    harness_stream_add(&stream, vector->frame, vector->frame_length);
    bool ok = stream.count == 1 && harness_stream_outside(&stream) == 0 && stream.frames[0].type == vector->type &&
              stream.frames[0].seq == vector->seq && stream.frames[0].timestamp == vector->timestamp &&
              stream.frames[0].length == vector->payload_length &&
              (vector->payload_length == 0 ||
               memcmp(harness_payload(&stream, 0), vector->payload, vector->payload_length) == 0);
    harness_stream_free(&stream);
    if (vector->payload_length > HARNESS_MAX_PAYLOAD) {
        return false;
    }
    size_t size =
        harness_encode(vector->type, vector->seq, vector->timestamp, vector->payload, vector->payload_length, made);
    return ok && size == vector->frame_length && memcmp(made, vector->frame, size) == 0;
}

// A "stream" line: this reader finds the named frames, in order, and no others.
static bool harness_vector_stream_ok(const char *input_hex, char *names)
{
    uint8_t *input;
    size_t   length;
    if (!harness_hex(input_hex, &input, &length)) {
        return false;
    }
    harness_stream_t stream = {0};
    harness_stream_add(&stream, input, length);
    free(input);
    size_t found = 0;
    bool   ok    = true;
    if (strcmp(names, "-") != 0) {
        for (char *name = strtok(names, ","); name != NULL && ok; name = strtok(NULL, ",")) {
            const harness_vector_t *vector = harness_vector(name);
            ok = vector != NULL && found < stream.count && stream.frames[found].type == vector->type &&
                 stream.frames[found].seq == vector->seq && stream.frames[found].length == vector->payload_length;
            found++;
        }
    }
    ok = ok && found == stream.count;
    harness_stream_free(&stream);
    return ok;
}

// Reads the file and checks this harness's own reader against every line of it.
static bool harness_load_vectors(const char *path)
{
    static const char *const names[] = {"vectors: the file was read",
                                        "vectors: this harness reads and makes frames as they say"};
    harness_part_begin();
    FILE *file = fopen(path, "r");
    if (file == NULL) {
        harness_check(false, names[0], "cannot open %s (give it with --vectors)", path);
        harness_part_end(names, 2);
        return false;
    }
    char *line       = malloc(HARNESS_LINE_MAX);
    int   bad_frames = 0;
    int   bad_streams = 0;
    int   streams     = 0;
    while (line != NULL && fgets(line, HARNESS_LINE_MAX, file) != NULL) {
        char kind[8];
        char name[HARNESS_NAME_MAX];
        int  offset = 0;
        if (sscanf(line, "%7s %47s %n", kind, name, &offset) < 2 || offset == 0) {
            continue;
        }
        char *rest = &line[offset];
        rest[strcspn(rest, "\r\n")] = '\0';
        if (strcmp(kind, "frame") == 0 && harness_vector_count < HARNESS_VECTORS_MAX) {
            harness_vector_t *vector = &harness_vectors[harness_vector_count];
            unsigned          type, seq;
            unsigned long     timestamp;
            int               used = 0;
            if (sscanf(rest, "%u %u %lu %n", &type, &seq, &timestamp, &used) < 3 || used == 0) {
                bad_frames++;
                continue;
            }
            char *payload_hex = &rest[used];
            char *frame_hex   = strchr(payload_hex, ' ');
            if (frame_hex == NULL) {
                bad_frames++;
                continue;
            }
            *frame_hex++ = '\0';
            strncpy(vector->name, name, sizeof vector->name - 1);
            vector->type      = (uint8_t)type;
            vector->seq       = (uint16_t)seq;
            vector->timestamp = (uint32_t)timestamp;
            if (!harness_hex(payload_hex, &vector->payload, &vector->payload_length) ||
                !harness_hex(frame_hex, &vector->frame, &vector->frame_length) || vector->frame == NULL) {
                bad_frames++;
                continue;
            }
            harness_vector_count++;
            if (!harness_vector_frame_ok(vector)) {
                bad_frames++;
            }
        } else if (strcmp(kind, "stream") == 0) {
            char *names_text = strchr(rest, ' ');
            if (names_text == NULL) {
                bad_streams++;
                continue;
            }
            *names_text++ = '\0';
            streams++;
            if (!harness_vector_stream_ok(rest, names_text)) {
                bad_streams++;
            }
        }
    }
    free(line);
    fclose(file);
    bool found = harness_vector("sync") != NULL && harness_vector("ping") != NULL &&
                 harness_vector("hello") != NULL && harness_vector("unknown") != NULL;
    harness_check(found, names[0], "it has no sync, ping, hello or unknown frame");
    bool agrees = harness_check(found && bad_frames == 0 && bad_streams == 0 && streams > 0, names[1],
                                "%d of %d frame lines and %d of %d stream lines disagree", bad_frames,
                                harness_vector_count, bad_streams, streams);
    return found && agrees;
}

// =============================================================================
// Helpers: the node program as a child
// =============================================================================

// Adds one argument to a command line, quoted as the C runtime's parser expects (backslashes before a quote are
// doubled).
static bool harness_append_argument(char *command, size_t size, const char *argument)
{
    size_t at     = strlen(command);
    bool   quotes = argument[0] == '\0' || strpbrk(argument, " \t\"") != NULL;
    size_t worst  = strlen(argument) * 2 + 4;
    if (at + worst >= size) {
        return false;
    }
    if (at > 0) {
        command[at++] = ' ';
    }
    if (!quotes) {
        strcpy(&command[at], argument);
        return true;
    }
    command[at++] = '"';
    size_t slashes = 0;
    for (const char *c = argument; *c != '\0'; c++) {
        if (*c == '\\') {
            slashes++;
        } else if (*c == '"') {
            for (size_t i = 0; i < slashes + 1; i++) {
                command[at++] = '\\';
            }
            slashes = 0;
        } else {
            slashes = 0;
        }
        command[at++] = *c;
    }
    for (size_t i = 0; i < slashes; i++) {
        command[at++] = '\\';
    }
    command[at++] = '"';
    command[at]   = '\0';
    return true;
}

// Starts the node with its arguments, --tunnel if they don't have it, and `extra`. Its standard input and output
// are pipes held here; its text goes nowhere (or where this program's goes, with --node-text).
static bool harness_start(harness_run_t *run, const char *const extra[], int extra_count)
{
    static char command[HARNESS_COMMAND_MAX];
    memset(run, 0, sizeof *run);
    command[0]  = '\0';
    bool fits   = harness_append_argument(command, sizeof command, harness_node_path);
    bool tunnel = false;
    for (int i = 0; i < harness_node_argument_count; i++) {
        tunnel = tunnel || strcmp(harness_node_arguments[i], "--tunnel") == 0;
        fits   = fits && harness_append_argument(command, sizeof command, harness_node_arguments[i]);
    }
    if (!tunnel) {
        fits = fits && harness_append_argument(command, sizeof command, "--tunnel");
    }
    for (int i = 0; i < extra_count; i++) {
        fits = fits && harness_append_argument(command, sizeof command, extra[i]);
    }
    if (!fits) {
        return false;
    }

    SECURITY_ATTRIBUTES inherited = {.nLength = sizeof inherited, .bInheritHandle = TRUE};
    HANDLE              node_in   = NULL;
    HANDLE              node_out  = NULL;
    HANDLE              node_text = NULL;
    if (!CreatePipe(&node_in, &run->to_node, &inherited, 0) ||
        !CreatePipe(&run->from_node, &node_out, &inherited, 0)) {
        return false;
    }
    // Only the node's ends go to the node.
    SetHandleInformation(run->to_node, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(run->from_node, HANDLE_FLAG_INHERIT, 0);
    if (harness_node_text) {
        node_text = GetStdHandle(STD_ERROR_HANDLE);
    } else {
        node_text = CreateFileA("NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, &inherited, OPEN_EXISTING,
                                0, NULL);
    }

    STARTUPINFOA start = {.cb = sizeof start, .dwFlags = STARTF_USESTDHANDLES, .hStdInput = node_in,
                          .hStdOutput = node_out, .hStdError = node_text};
    PROCESS_INFORMATION made = {0};
    bool started = CreateProcessA(NULL, command, NULL, NULL, TRUE, 0, NULL, NULL, &start, &made) != 0;
    CloseHandle(node_in);
    CloseHandle(node_out);
    if (!harness_node_text && node_text != INVALID_HANDLE_VALUE) {
        CloseHandle(node_text);
    }
    if (!started) {
        CloseHandle(run->to_node);
        CloseHandle(run->from_node);
        memset(run, 0, sizeof *run);
        return false;
    }
    CloseHandle(made.hThread);
    run->process = made.hProcess;
    return true;
}

// Takes what the node has written so far. Never waits.
static void harness_pump(harness_run_t *run)
{
    uint8_t chunk[HARNESS_READ_CHUNK];
    while (!run->output_closed) {
        DWORD waiting = 0;
        if (!PeekNamedPipe(run->from_node, NULL, 0, NULL, &waiting, NULL)) {
            run->output_closed = true; // the node has ended and everything it wrote has been read
            return;
        }
        if (waiting == 0) {
            return;
        }
        DWORD length = 0;
        if (!ReadFile(run->from_node, chunk, sizeof chunk, &length, NULL) || length == 0) {
            run->output_closed = true;
            return;
        }
        harness_stream_add(&run->stream, chunk, length);
    }
}

static void harness_pump_for(harness_run_t *run, DWORD ms)
{
    DWORD began = GetTickCount();
    do {
        harness_pump(run);
        Sleep(HARNESS_POLL_MS);
    } while (GetTickCount() - began < ms);
    harness_pump(run);
}

// The first frame of `type` at or after `from`, waiting up to `ms` for it; HARNESS_NO_FRAME if it doesn't come.
static int harness_find(harness_run_t *run, int from, uint8_t type, DWORD ms)
{
    DWORD began = GetTickCount();
    int   next  = from;
    for (;;) {
        harness_pump(run);
        for (; next < (int)run->stream.count; next++) {
            if (run->stream.frames[next].type == type) {
                return next;
            }
        }
        if (run->output_closed || GetTickCount() - began >= ms) {
            return HARNESS_NO_FRAME;
        }
        Sleep(HARNESS_POLL_MS);
    }
}

static bool harness_send(harness_run_t *run, const uint8_t *bytes, size_t length)
{
    DWORD written = 0;
    return WriteFile(run->to_node, bytes, (DWORD)length, &written, NULL) && written == length;
}

static bool harness_send_vector(harness_run_t *run, const char *name)
{
    const harness_vector_t *vector = harness_vector(name);
    return vector != NULL && harness_send(run, vector->frame, vector->frame_length);
}

static bool harness_send_settings(harness_run_t *run, const uint8_t *list, size_t length)
{
    uint8_t frame[HARNESS_MAX_FRAME];
    size_t  size = harness_encode(HARNESS_TYPE_NODE_SETTINGS, harness_seq++, GetTickCount() * 1000u, list, length, frame);
    return harness_send(run, frame, size);
}

static void harness_close_input(harness_run_t *run)
{
    if (run->to_node != NULL) {
        CloseHandle(run->to_node);
        run->to_node = NULL;
    }
}

// Waits for the node to end, still taking what it writes (a node that can't write can't end). False if it is
// still running after `ms`.
static bool harness_wait_exit(harness_run_t *run, DWORD ms, DWORD *code)
{
    DWORD began = GetTickCount();
    for (;;) {
        harness_pump(run);
        if (WaitForSingleObject(run->process, HARNESS_POLL_MS) == WAIT_OBJECT_0) {
            break;
        }
        if (GetTickCount() - began >= ms) {
            return false;
        }
    }
    harness_pump_for(run, HARNESS_POLL_MS); // what it wrote last
    return GetExitCodeProcess(run->process, code) != 0;
}

// Ends the run: a node still running (one this program started) is stopped.
static void harness_finish(harness_run_t *run)
{
    if (run->process != NULL) {
        if (WaitForSingleObject(run->process, 0) != WAIT_OBJECT_0) {
            TerminateProcess(run->process, 1);
            WaitForSingleObject(run->process, HARNESS_ANSWER_MS);
        }
        CloseHandle(run->process);
    }
    harness_close_input(run);
    if (run->from_node != NULL) {
        CloseHandle(run->from_node);
    }
    harness_stream_free(&run->stream);
    memset(run, 0, sizeof *run);
}

// =============================================================================
// Helpers: what the node's frames must hold
// =============================================================================

// A NODE_SETTINGS list (§13): (key, length, value) entries that end where the payload ends.
static bool harness_settings_valid(const uint8_t *list, size_t length)
{
    size_t at = 0;
    while (at < length) {
        if (length - at < 2 || length - at - 2 < list[at + 1]) {
            return false;
        }
        at += 2u + list[at + 1];
    }
    return true;
}

static bool harness_settings_has(const uint8_t *list, size_t length, uint8_t key)
{
    for (size_t at = 0; at + 2 <= length; at += 2u + list[at + 1]) {
        if (list[at] == key) {
            return true;
        }
    }
    return false;
}

static bool harness_settings_has_action(const uint8_t *list, size_t length)
{
    for (size_t at = 0; at + 2 <= length; at += 2u + list[at + 1]) {
        if (list[at] >= HARNESS_KEY_FIRST_ACTION) {
            return true;
        }
    }
    return false;
}

// The list of a node's NODE_SETTINGS frame: well formed, and none of the three keys a PC node leaves out.
static bool harness_settings_hide_unused(const harness_stream_t *stream, int index, const char **why)
{
    const uint8_t *list   = harness_payload(stream, index);
    size_t         length = stream->frames[index].length;
    if (!harness_settings_valid(list, length)) {
        *why = "the list is cut off";
    } else if (harness_settings_has(list, length, HARNESS_KEY_STATUS_LIGHT)) {
        *why = "it lists the status light (key 0x02)";
    } else if (harness_settings_has(list, length, HARNESS_KEY_BOOTSEL)) {
        *why = "it lists BOOTSEL pairing (key 0x09)";
    } else if (harness_settings_has(list, length, HARNESS_KEY_FIND_SERVICE)) {
        *why = "it lists find-service (key 0x0B)";
    } else {
        return true;
    }
    return false;
}

// NODE_BOARD (§4.1): features, the board's name, the serial. Says what is wrong, never the serial itself.
static const char *harness_board_fault(const uint8_t *payload, size_t length)
{
    if (length < 2 || payload[1] > HARNESS_BOARD_NAME_MAX || length < 2u + payload[1] + 1u) {
        return "too short for its name and a serial";
    }
    size_t         name_length = payload[1];
    const uint8_t *serial      = &payload[2 + name_length + 1];
    size_t         serial_length = payload[2 + name_length];
    if (name_length != strlen(harness_board) || memcmp(&payload[2], harness_board, name_length) != 0) {
        return "the board name is not the expected one (--board)";
    }
    if (payload[0] & HARNESS_BOARD_UPDATES) {
        return "it says it takes firmware updates over the tunnel";
    }
    if (serial_length == 0 || serial_length > HARNESS_BOARD_SERIAL_MAX || length < 2 + name_length + 1 + serial_length) {
        return "the serial is missing, too long or cut off";
    }
    for (size_t i = 0; i < serial_length; i++) {
        bool letter_or_digit = (serial[i] >= '0' && serial[i] <= '9') || (serial[i] >= 'A' && serial[i] <= 'Z') ||
                               (serial[i] >= 'a' && serial[i] <= 'z');
        if (!letter_or_digit) {
            return "the serial has a character that is no letter or digit";
        }
    }
    if (serial_length >= 2 && memcmp(serial, HARNESS_PEER_PREFIX, 2) == 0) {
        return "the serial starts like a computer's (RC)";
    }
    if (serial_length <= strlen(HARNESS_SERIAL_PREFIX) ||
        memcmp(serial, HARNESS_SERIAL_PREFIX, strlen(HARNESS_SERIAL_PREFIX)) != 0) {
        return "the serial does not start with 5043 and go on";
    }
    return NULL;
}

// Sends PING then SYNC from the vectors (the order the service uses, §3) and waits for the first frame back.
// Returns false, with the reason printed under `name`, if the node ends or stays silent.
static bool harness_open_tunnel(harness_run_t *run, const char *name)
{
    if (!harness_send_vector(run, "ping") || !harness_send_vector(run, "sync")) {
        return harness_check(false, name, "cannot write to the node's standard input");
    }
    DWORD began = GetTickCount();
    while (run->stream.count == 0 && !run->output_closed && GetTickCount() - began < HARNESS_FIRST_FRAME_MS) {
        harness_pump(run);
        Sleep(HARNESS_POLL_MS);
    }
    if (run->stream.count > 0) {
        return true;
    }
    DWORD code = 0;
    if (run->output_closed && harness_wait_exit(run, HARNESS_ANSWER_MS, &code)) {
        return harness_check(false, name, "the node ended with exit code %lu before it answered", (unsigned long)code);
    }
    return harness_check(false, name, "no frame from the node in %d s", HARNESS_FIRST_FRAME_MS / 1000);
}

// The PONG to the vectors' PING: its cookie, and the PING frame's timestamp.
static bool harness_is_pong(const harness_stream_t *stream, int index)
{
    const harness_vector_t *ping = harness_vector("ping");
    const harness_frame_t  *frame = &stream->frames[index];
    return frame->type == HARNESS_TYPE_PONG && frame->length >= HARNESS_PONG_SIZE &&
           memcmp(harness_payload(stream, index), ping->payload, 4) == 0 &&
           harness_read_32(harness_payload(stream, index) + 4) == ping->timestamp;
}

// =============================================================================
// The checks
// =============================================================================

// A start the service must never make: refused as a usage error, before the adapter is looked at, with nothing on
// standard output. Needs no adapter.
static void harness_usage_case(const char *name, const char *const extra[], int extra_count)
{
    const char *const names[] = {name};
    harness_run_t     run;
    harness_part_begin();
    if (!harness_start(&run, extra, extra_count)) {
        harness_check(false, name, "cannot start the node program (error %lu)", GetLastError());
        return;
    }
    DWORD code = 0;
    if (!harness_wait_exit(&run, HARNESS_USAGE_EXIT_MS, &code)) {
        harness_check(false, name, "the node was still running after %d s", HARNESS_USAGE_EXIT_MS / 1000);
    } else if (code != HARNESS_EXIT_USAGE) {
        harness_check(false, name, "exit code %lu, not %d", (unsigned long)code, HARNESS_EXIT_USAGE);
    } else {
        harness_check(run.stream.used == 0, name, "%lu bytes on standard output, which is for frames only",
                      (unsigned long)run.stream.used);
    }
    harness_finish(&run);
    harness_part_end(names, 1);
}

static void harness_usage_cases(void)
{
    static const char *const method_wait[]   = {"--method", "wait"};
    static const char *const method_direct[] = {"--method", "direct"};
    static const char *const input_file[]    = {"--input-file", "harness-no-such-file.txt"};
    static const char *const run_seconds[]   = {"--run-seconds", "5"};
    static const char *const window[]        = {"--connect-window", "full"};
    static const char *const unknown[]       = {"--no-such-option", "1"};
    harness_usage_case("usage: --tunnel --method wait gives exit 2", method_wait, 2);
    harness_usage_case("usage: --tunnel --method direct gives exit 2", method_direct, 2);
    harness_usage_case("usage: --tunnel --input-file gives exit 2", input_file, 2);
    harness_usage_case("usage: --tunnel --run-seconds gives exit 2", run_seconds, 2);
    harness_usage_case("usage: --tunnel --connect-window gives exit 2", window, 2);
    harness_usage_case("usage: --tunnel with an unknown option gives exit 2", unknown, 2);
}

// The start-up exchange (§3, §4.1, §10, §13, §15), a frame type nobody knows, the settings a PC node leaves out,
// then the Restart action.
static void harness_exchange(void)
{
    static const char *const names[] = {
        "start-up: silent until the first frame",
        "start-up: PONG first, with the PING's cookie and time",
        "start-up: HELLO next (protocol version, largest payload)",
        "start-up: NODE_BOARD after HELLO (board, no updates, serial)",
        "start-up: BLUETOOTH_STATE after NODE_BOARD",
        "start-up: NODE_SETTINGS after BLUETOOTH_STATE, without the keys a PC node has no use for",
        "start-up: IDENTITY after NODE_SETTINGS",
        "unknown frame type: answered with ERROR 1",
        "settings: the three unused keys are skipped when set",
        "sequence numbers: from 0, none missing",
        "restart: answered, then exit 8",
        "restart run: every byte on standard output was in a valid frame",
    };
    enum { NAMES = sizeof names / sizeof names[0] };
    harness_run_t run;
    harness_part_begin();
    if (!harness_start(&run, NULL, 0)) {
        harness_check(false, names[0], "cannot start the node program (error %lu)", GetLastError());
        harness_part_end(names, NAMES);
        return;
    }
    harness_stream_t *stream = &run.stream;

    harness_pump_for(&run, HARNESS_QUIET_MS);
    harness_check(stream->used == 0, names[0], "%lu bytes before anything was sent", (unsigned long)stream->used);
    if (!harness_open_tunnel(&run, names[1])) {
        harness_finish(&run);
        harness_part_end(names, NAMES);
        return;
    }
    harness_check(harness_is_pong(stream, 0) && stream->frames[0].seq == 0, names[1],
                  "the first frame has type 0x%02x, seq %u, %u bytes", (unsigned)stream->frames[0].type,
                  (unsigned)stream->frames[0].seq, (unsigned)stream->frames[0].length);

    // The five that answer SYNC, in this order, right after the PONG.
    static const uint8_t order[] = {HARNESS_TYPE_HELLO, HARNESS_TYPE_NODE_BOARD, HARNESS_TYPE_BLUETOOTH_STATE,
                                    HARNESS_TYPE_NODE_SETTINGS, HARNESS_TYPE_IDENTITY};
    enum { ORDER = sizeof order };
    harness_find(&run, ORDER, order[ORDER - 1], HARNESS_ANSWER_MS);
    for (int i = 0; i < ORDER; i++) {
        int                    index = 1 + i;
        const char            *name  = names[2 + i];
        const harness_frame_t *frame = &stream->frames[index];
        if ((int)stream->count <= index) {
            harness_check(false, name, "only %lu frames came", (unsigned long)stream->count);
            continue;
        }
        if (frame->type != order[i]) {
            harness_check(false, name, "frame %d has type 0x%02x, not 0x%02x", index, (unsigned)frame->type,
                          (unsigned)order[i]);
            continue;
        }
        const uint8_t *payload = harness_payload(stream, index);
        const char    *why     = NULL;
        switch (order[i]) {
        case HARNESS_TYPE_HELLO: {
            const harness_vector_t *hello = harness_vector("hello");
            // As in the vectors' HELLO: protocol version 1 and a largest payload of 2048. The firmware version
            // and the device count are the node's own.
            bool ok = frame->length >= HARNESS_HELLO_SIZE && hello->payload_length >= HARNESS_HELLO_SIZE &&
                      memcmp(payload, hello->payload, 2) == 0 && memcmp(payload + 6, hello->payload + 6, 2) == 0 &&
                      payload[5] >= 1;
            if (harness_check(ok, name, "%u bytes, or another protocol version, payload limit or no devices",
                              (unsigned)frame->length)) {
                printf("     firmware %u.%u.%u, up to %u devices\n", (unsigned)payload[2], (unsigned)payload[3],
                       (unsigned)payload[4], (unsigned)payload[5]);
            }
            break;
        }
        case HARNESS_TYPE_NODE_BOARD:
            why = harness_board_fault(payload, frame->length);
            harness_check(why == NULL, name, "%s", why != NULL ? why : "");
            break;
        case HARNESS_TYPE_BLUETOOTH_STATE:
            harness_check(frame->length >= 1 && payload[0] <= 1, name, "%u bytes, or a value that is not 0 or 1",
                          (unsigned)frame->length);
            break;
        case HARNESS_TYPE_NODE_SETTINGS:
            if (harness_settings_hide_unused(stream, index, &why) &&
                !harness_settings_has(payload, frame->length, HARNESS_KEY_MAX_DEVICES)) {
                why = "it does not list the device limit (key 0x01)";
            } else if (why == NULL && harness_settings_has_action(payload, frame->length)) {
                why = "it lists an action (a key from 0x80)";
            }
            harness_check(why == NULL, name, "%s", why != NULL ? why : "");
            break;
        default:
            harness_check(frame->length >= HARNESS_IDENTITY_SIZE, name, "%u bytes, under %d",
                          (unsigned)frame->length, HARNESS_IDENTITY_SIZE);
            break;
        }
    }

    // A type nobody knows (the vectors' 0x99): ERROR, code 1, naming the frame.
    const harness_vector_t *unknown = harness_vector("unknown");
    int                     from    = (int)stream->count;
    harness_send_vector(&run, "unknown");
    int at = harness_find(&run, from, HARNESS_TYPE_ERROR, HARNESS_ANSWER_MS);
    harness_check(at != HARNESS_NO_FRAME && stream->frames[at].length >= HARNESS_ERROR_SIZE &&
                      harness_payload(stream, at)[0] == HARNESS_ERROR_UNKNOWN &&
                      harness_payload(stream, at)[1] == unknown->type &&
                      harness_read_16(harness_payload(stream, at) + 2) == unknown->seq,
                  names[7], at == HARNESS_NO_FRAME ? "no ERROR frame came" : "the ERROR frame names another code or frame");

    // The service sets the three keys anyway: skipped like unknown keys, and the full list that answers still
    // leaves them out.
    static const uint8_t unused[] = {HARNESS_KEY_STATUS_LIGHT, 1, 0, HARNESS_KEY_BOOTSEL, 1, 0,
                                     HARNESS_KEY_FIND_SERVICE, 1, 0};
    const char *why = "no NODE_SETTINGS answer came";
    from            = (int)stream->count;
    harness_send_settings(&run, unused, sizeof unused);
    at = harness_find(&run, from, HARNESS_TYPE_NODE_SETTINGS, HARNESS_ANSWER_MS);
    harness_check(at != HARNESS_NO_FRAME && harness_settings_hide_unused(stream, at, &why), names[8], "%s", why);

    // Restart (§13): the full list answers, then the program ends with its restart code.
    static const uint8_t restart[] = {HARNESS_KEY_RESTART, 0};
    from                           = (int)stream->count;
    harness_send_settings(&run, restart, sizeof restart);
    at         = harness_find(&run, from, HARNESS_TYPE_NODE_SETTINGS, HARNESS_ANSWER_MS);
    DWORD code = 0;
    if (!harness_wait_exit(&run, HARNESS_EXIT_MS, &code)) {
        harness_check(false, names[10], "the node was still running %d s after Restart", HARNESS_EXIT_MS / 1000);
    } else {
        harness_check(at != HARNESS_NO_FRAME && code == HARNESS_EXIT_RESTART, names[10],
                      "exit code %lu (want %d), NODE_SETTINGS answer %s", (unsigned long)code, HARNESS_EXIT_RESTART,
                      at != HARNESS_NO_FRAME ? "came" : "did not come");
    }

    // Over the whole run, the frames written while stopping included.
    size_t gap = 0;
    while (gap < stream->count && stream->frames[gap].seq == (uint16_t)gap) {
        gap++;
    }
    harness_check(gap == stream->count, names[9], "frame %lu of %lu has seq %u", (unsigned long)gap,
                  (unsigned long)stream->count, gap < stream->count ? (unsigned)stream->frames[gap].seq : 0);
    if (harness_check(harness_stream_outside(stream) == 0, names[11], "%lu of %lu bytes were in no frame",
                      (unsigned long)harness_stream_outside(stream), (unsigned long)stream->used)) {
        printf("     %lu frames, %lu bytes\n", (unsigned long)stream->count, (unsigned long)stream->used);
    }
    harness_finish(&run);
    harness_part_end(names, NAMES);
}

// The service goes away: its end of the pipe closes, and the node ends with exit 7.
static void harness_pipe_closed(void)
{
    static const char *const names[] = {
        "pipe closed: the tunnel was open (PONG came)",
        "pipe closed: exit 7 after standard input is closed",
        "pipe closed run: every byte on standard output was in a valid frame",
    };
    enum { NAMES = sizeof names / sizeof names[0] };
    harness_run_t run;
    harness_part_begin();
    if (!harness_start(&run, NULL, 0)) {
        harness_check(false, names[0], "cannot start the node program (error %lu)", GetLastError());
        harness_part_end(names, NAMES);
        return;
    }
    if (!harness_open_tunnel(&run, names[0])) {
        harness_finish(&run);
        harness_part_end(names, NAMES);
        return;
    }
    harness_check(harness_is_pong(&run.stream, 0), names[0], "the first frame has type 0x%02x",
                  (unsigned)run.stream.frames[0].type);
    harness_pump_for(&run, HARNESS_QUIET_MS); // the answers to SYNC
    harness_close_input(&run);
    DWORD code = 0;
    if (!harness_wait_exit(&run, HARNESS_EXIT_MS, &code)) {
        harness_check(false, names[1], "the node was still running %d s after its input closed",
                      HARNESS_EXIT_MS / 1000);
    } else {
        harness_check(code == HARNESS_EXIT_SERVICE, names[1], "exit code %lu, not %d", (unsigned long)code,
                      HARNESS_EXIT_SERVICE);
    }
    harness_check(harness_stream_outside(&run.stream) == 0, names[2], "%lu of %lu bytes were in no frame",
                  (unsigned long)harness_stream_outside(&run.stream), (unsigned long)run.stream.used);
    harness_finish(&run);
    harness_part_end(names, NAMES);
}

// =============================================================================
// Entry point
// =============================================================================

static void harness_print_usage(void)
{
    printf("usage: blueteeth-pc-harness [--no-radio] [--node-text] [--board <name>] [--vectors <file>]\n"
           "                            <node program> [node arguments...]\n"
           "  --no-radio   only the checks that need no adapter (starts the service must never make)\n"
           "  --node-text  show the node's own text (it can hold Bluetooth addresses); thrown away otherwise\n"
           "  --board      the board name NODE_BOARD must carry (default %s)\n"
           "  --vectors    protocol/vectors.txt (default %s)\n"
           "  The node arguments are those the service gives: --adapter, --data, --firmware, --log. --tunnel is\n"
           "  added. Use a data folder made for the test: the node is restarted and its settings are written to.\n",
           HARNESS_DEFAULT_BOARD, HARNESS_VECTORS_FILE);
}

int main(int argc, char **argv)
{
    const char *vectors  = HARNESS_VECTORS_FILE;
    bool        no_radio = false;
    int         at       = 1;
    setvbuf(stdout, NULL, _IONBF, 0);
    for (; at < argc && strncmp(argv[at], "--", 2) == 0; at++) {
        if (strcmp(argv[at], "--no-radio") == 0) {
            no_radio = true;
        } else if (strcmp(argv[at], "--node-text") == 0) {
            harness_node_text = true;
        } else if (strcmp(argv[at], "--board") == 0 && at + 1 < argc) {
            harness_board = argv[++at];
        } else if (strcmp(argv[at], "--vectors") == 0 && at + 1 < argc) {
            vectors = argv[++at];
        } else {
            harness_print_usage();
            return 2;
        }
    }
    if (at >= argc) {
        harness_print_usage();
        return 2;
    }
    harness_node_path           = argv[at];
    harness_node_arguments      = &argv[at + 1];
    harness_node_argument_count = argc - at - 1;

    if (harness_load_vectors(vectors)) {
        harness_usage_cases();
        if (!no_radio) {
            harness_exchange();
            Sleep(HARNESS_BETWEEN_MS);
            harness_pipe_closed();
        }
    }
    printf("%d passed, %d failed%s\n", harness_passed, harness_failed,
           no_radio ? " (only the checks that need no adapter were run)" : "");
    return harness_failed == 0 ? 0 : 1;
}
