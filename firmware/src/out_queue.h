/*
 * Reports on their way to one Bluetooth LE device. BTstack sends one at a time
 * and refuses the next until the device has confirmed it, a few connection
 * intervals later. A console or a game changes rumble faster than that, and says
 * only once that it stops: so what comes meanwhile waits here.
 *
 * An output report takes the place of the last one waiting if that has the same
 * ID: for rumble and lights the newest is what matters. Feature reports all go,
 * in order.
 *
 * Pure module: tested on the host. hid_le.c sends what it gives.
 */

#ifndef OUT_QUEUE_H
#define OUT_QUEUE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    OUT_QUEUE_FIXED = 3, // before each report: its type, ID and length
    OUT_QUEUE_SIZE  = OUT_QUEUE_FIXED + 255 + 64, // the longest report always fits an empty one
};

typedef struct {
    uint8_t  data[OUT_QUEUE_SIZE];
    uint16_t used;
    uint16_t last;    // where the last report starts, if there is one
    bool     sending; // the first one, which stays where it is until it's done
} out_queue_t;

typedef struct {
    uint8_t        type;
    uint8_t        id;
    uint8_t        length;
    const uint8_t *data; // in the queue: good until out_queue_done()
} out_report_t;

void out_queue_init(out_queue_t *queue);

// Takes a copy. `newest_only`: it may replace the last one waiting. False if
// there is no room.
bool out_queue_put(out_queue_t *queue, const out_report_t *report, bool newest_only);

// The report to send now; false if there is none, or one is being sent.
bool out_queue_next(const out_queue_t *queue, out_report_t *report);

// That one is being sent.
void out_queue_sending(out_queue_t *queue);

// The first one has gone, or never will.
void out_queue_done(out_queue_t *queue);

#endif
