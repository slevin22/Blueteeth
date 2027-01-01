/*
 * When the node tries the service over Wi-Fi again (net_link.c).
 *
 * Pure: no SDK headers, so it is unit tested on the host.
 */
#ifndef NET_RETRY_H
#define NET_RETRY_H

#include <stdbool.h>
#include <stdint.h>

// Whether to connect at `now_ms`. `possible`: set up, with Wi-Fi and without
// the service on USB. `next_ms`, kept by the caller, is the earliest time for
// the next try. Once passed it follows the clock while none is possible: left
// behind by over 24.8 days, it would read as one to come.
static inline bool net_retry_due(bool possible, uint32_t now_ms, uint32_t *next_ms)
{
    if ((int32_t)(now_ms - *next_ms) < 0) {
        return false;
    }
    if (!possible) {
        *next_ms = now_ms;
    }
    return possible;
}

#endif
