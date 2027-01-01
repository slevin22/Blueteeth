/*
 * What a node that is a Bluetooth controller (pad_node.h) says and hears, without the radio:
 *
 * - PAD_IDENTITY (protocol/tunnel.md §27): what it is to the receiver.
 * - The messages on a HID link's control channel (Bluetooth HID Profile 1.1.1, §3.1).
 * - The reports that wait for the radio when a device is passed on as it is.
 *
 * Pure module: tested on the host.
 */
#ifndef PAD_HID_H
#define PAD_HID_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    PAD_KIND_CONVERTED = 0, // a Pro Controller (pro_pad.h)
    PAD_KIND_AS_IS     = 1, // the device the identity describes

    PAD_MAX_NAME       = 32,
    PAD_MAX_NEUTRAL    = 128,
    PAD_MAX_DESCRIPTOR = 1024,
    PAD_MAX_REPORT     = 560, // a DualSense's longest, with room
    PAD_IDENTITY_HEAD  = 11,  // the fields before the name's length

    // Report types, as HIDP has them.
    PAD_REPORT_INPUT   = 1,
    PAD_REPORT_OUTPUT  = 2,
    PAD_REPORT_FEATURE = 3,
    PAD_REPORT_ANSWER  = 0x10, // with one of them: the answer to PAD_ASK

    // The first byte of what goes on a channel.
    PAD_HID_INPUT  = 0xA1,
    PAD_HID_OUTPUT = 0xA2,

    PAD_QUEUE = 8,
};

// HIDP handshake results.
enum {
    PAD_SHAKE_OK          = 0x00,
    PAD_SHAKE_NOT_READY   = 0x01,
    PAD_SHAKE_UNSUPPORTED = 0x03,
    PAD_SHAKE_INVALID     = 0x04,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint8_t  kind;
    uint32_t device_class; // 24 bits
    uint8_t  id_source;    // 1 Bluetooth SIG, 2 USB-IF
    uint16_t vendor_id;
    uint16_t product_id;
    uint16_t version;
    char     name[PAD_MAX_NAME + 1];
    uint8_t  neutral[PAD_MAX_NEUTRAL]; // the input report that says nothing is held
    uint8_t  neutral_length;           // 0: none is known
    uint8_t  descriptor[PAD_MAX_DESCRIPTOR];
    uint16_t descriptor_length;
} pad_identity_t;

typedef enum {
    PAD_SAYS_NOTHING = 0,
    PAD_SAYS_SHAKE,    // answer with `shake`
    PAD_SAYS_PROTOCOL, // answer that it's in report mode
    PAD_SAYS_REPORT,   // a report for the device, `type`, then `shake` if it's a SET_REPORT
    PAD_SAYS_ASK,      // wants report `id` of `type`
    PAD_SAYS_UNPLUG,   // forgets this device
} pad_says_what_t;

typedef struct {
    pad_says_what_t what;
    uint8_t         shake;
    bool            shakes; // PAD_SAYS_REPORT: it waits for a handshake
    uint8_t         type;
    uint8_t         id;
    const uint8_t  *report; // its ID first
    size_t          length;
} pad_says_t;

typedef struct {
    uint16_t length;
    uint8_t  data[PAD_MAX_REPORT];
} pad_report_t;

typedef struct {
    pad_report_t waiting[PAD_QUEUE];
    uint8_t      first;
    uint8_t      count;
} pad_queue_t;

// =============================================================================
// Public API
// =============================================================================

// Reads a PAD_IDENTITY payload. False, leaving `out` as it was, if it's malformed.
bool pad_identity_read(const uint8_t *payload, size_t length, pad_identity_t *out);

// Whether two are the same to a receiver, and a number that is the same only then (nearly).
bool     pad_identity_same(const pad_identity_t *a, const pad_identity_t *b);
uint32_t pad_identity_mark(const pad_identity_t *identity);

// What a message on the control channel, or `interrupt`, asks.
pad_says_t pad_hid_hear(const uint8_t *message, size_t length, bool interrupt);

// The reports that wait. When it's full the oldest goes: a later one says what is held too.
void                pad_queue_reset(pad_queue_t *queue);
bool                pad_queue_put(pad_queue_t *queue, const uint8_t *report, size_t length);
const pad_report_t *pad_queue_next(const pad_queue_t *queue); // NULL: none
void                pad_queue_sent(pad_queue_t *queue);

#endif
