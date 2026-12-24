/*
 * Input reports on their way to the service over Wi-Fi, in numbered batches
 * (protocol/tunnel.md §22, firmware 0.14.0): what is still to be sent or
 * confirmed, and which road the next batch takes.
 *
 * A batch by UDP carries every report the service hasn't confirmed, so the
 * next one makes good a lost one at once. Over the TCP link each report goes
 * once. Reports start on the link and move to UDP once the service has
 * answered there, and go back if it stops answering; none is handed over
 * twice on the way (the service knows their numbers).
 *
 * When Wi-Fi stalls and the queue fills, a controller's older reports give
 * way to its newer ones: its buttons and sticks as they are now matter, not
 * as they were. A mouse's movements and a keyboard's keys are kept as long as
 * there is room.
 *
 * Pure module: no SDK headers, so it is unit tested on the host. net_link.c
 * seals and sends what it gives.
 */

#ifndef INPUT_QUEUE_H
#define INPUT_QUEUE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    INPUT_BATCH_FIXED = 4,  // before the reports: the last number, u32 LE
    INPUT_ENTRY_FIXED = 10, // before each: behind u16, dev, generation, time u32, length u16
    // Reports waiting, with what is kept of each. A whole queue fits in one
    // datagram on any network (at most 1500 bytes with every header).
    INPUT_QUEUE_SIZE = 1300,
    INPUT_BATCH_MAX  = INPUT_BATCH_FIXED + INPUT_QUEUE_SIZE,
    INPUT_NEVER_MS   = 0x7FFFFFFF, // input_queue_due(): nothing to wait for
    // Datagrams on their way at once, not counting what is sent again.
    INPUT_FLYING_MOST = 6,
};

// =============================================================================
// Types
// =============================================================================

typedef enum {
    INPUT_ROAD_LINK, // the TCP link
    INPUT_ROAD_BOTH, // the link still, until what went over it is confirmed
    INPUT_ROAD_UDP,
} input_road_t;

typedef enum {
    INPUT_SEND_NOTHING,
    INPUT_SEND_LINK, // a batch as an INPUT_BATCH frame
    INPUT_SEND_UDP,  // a batch as a datagram
} input_send_t;

typedef struct {
    uint8_t      data[INPUT_QUEUE_SIZE];
    size_t       used;
    uint32_t     last;      // the last number given out
    uint32_t     written;   // the last number sent on the road now taken
    uint32_t     confirmed; // the last number the service has
    uint32_t     kept_from; // BOTH: those up to this one went before keeping began
    input_road_t road;
    bool         udp;         // the service takes datagrams
    bool         marked;      // the link's first batch has gone
    uint32_t     sent_ms;     // the last datagram
    uint32_t     heard_ms;    // the last confirmation, or when one began to be owed
    uint32_t     again_ms;    // send again after this long
    uint32_t     probe_ms;    // LINK: when to try UDP next
    uint32_t     retry_ms;    // ...and how long to leave it after that
    uint32_t     road_ms;     // since when on this road
    uint8_t      probes;      // tries left before leaving it
    uint32_t     let_go;      // reports given up for newer ones, in all
    uint32_t     moves;       // changes of road, in all
    // UDP: the datagrams on their way, as far as is known, oldest first:
    // the last number in each, and about how long it is.
    struct {
        uint32_t last;
        uint16_t length;
    } flying[INPUT_FLYING_MOST];
    uint8_t flights;
} input_queue_t;

// =============================================================================
// Public API
// =============================================================================

// An empty queue. `udp`: the service takes datagrams.
void input_queue_init(input_queue_t *queue, bool udp, uint32_t now_ms);

// Adds a report. `replaces`: a later one like it makes it worthless (a
// controller's state). False if it's too large for a batch.
bool input_queue_add(input_queue_t *queue, uint8_t dev, uint8_t generation, bool replaces,
                     uint32_t timestamp, const uint8_t *report, uint16_t length, uint32_t now_ms);

// What to send now, and its length. `link_free`: the link would take a batch
// without it waiting behind many others. Then write it with
// input_queue_encode(), send it, and say so with input_queue_sent(); ask
// again until it says nothing.
input_send_t input_queue_next(const input_queue_t *queue, bool link_free, uint32_t now_ms,
                              size_t *length);
void         input_queue_encode(const input_queue_t *queue, input_send_t send, uint8_t *out);
void         input_queue_sent(input_queue_t *queue, input_send_t send, uint32_t now_ms);

// The service has everything up to `number`.
void input_queue_confirmed(input_queue_t *queue, uint32_t number, uint32_t now_ms);

// Moves to the link if UDP has gone quiet. Call when input_queue_due() is up.
void input_queue_check(input_queue_t *queue, uint32_t now_ms);

// How long until something may be due though no report comes; INPUT_NEVER_MS
// if nothing is.
uint32_t input_queue_due(const input_queue_t *queue, uint32_t now_ms);

#endif // INPUT_QUEUE_H
