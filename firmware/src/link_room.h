/*
 * What a link's send queue takes when the service reads slowly, and which
 * link an answer leaves on (usb_link.c, pc/pc_link_*.c, tunnel_node.c).
 *
 * Input is worth less the older it is, and the next report replaces it; a
 * lost DEV_CONNECTED, DEV_DISCONNECTED or bond record leaves the service's
 * picture wrong for good. So input never fills a queue: room is kept for
 * everything else, and no more input waits than a USB node could hold (a
 * software node's queue is eight times that, and would replay it all).
 *
 * Pure: no SDK headers, so it is unit tested on the host.
 */
#ifndef LINK_ROOM_H
#define LINK_ROOM_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    LINK_ROOM_KEPT       = 1024, // bytes input leaves free: a dozen control frames
    LINK_ROOM_INPUT_MOST = 7168, // bytes that may wait when input joins: a USB node's 8192 less the room kept
    LINK_ROOM_TYPE_AT    = 2,    // where an encoded frame has its type (tunnel_frame.c)
    LINK_ROOM_TYPE_INPUT = 0x12, // TUNNEL_TYPE_INPUT_REPORT
};

// Whether the encoded `frame` is an input report.
static inline bool link_room_is_input(const uint8_t *frame, size_t length)
{
    return length > LINK_ROOM_TYPE_AT && frame[LINK_ROOM_TYPE_AT] == LINK_ROOM_TYPE_INPUT;
}

// Whether a frame of `length` bytes joins a queue of `size` bytes that holds
// `used`. Anything that fits does; `input` only while it leaves the room kept
// and no more than LINK_ROOM_INPUT_MOST waits.
static inline bool link_room_takes(size_t size, size_t used, size_t length, bool input)
{
    if (used > size || length > size - used) {
        return false;
    }
    if (!input) {
        return true;
    }
    size_t most = size > LINK_ROOM_KEPT ? size - LINK_ROOM_KEPT : 0;
    if (most > LINK_ROOM_INPUT_MOST) {
        most = LINK_ROOM_INPUT_MOST;
    }
    return used + length <= most;
}

// Whether a frame leaves over USB rather than Wi-Fi. `usb_present`: the
// service has spoken over USB in the last few seconds. Wi-Fi is closed for
// that within a second (net_link.c), and until then answers to what came by
// USB must not leave by Wi-Fi.
static inline bool link_room_over_usb(bool wifi_ready, bool usb_present)
{
    return usb_present || !wifi_ready;
}

#endif // LINK_ROOM_H
