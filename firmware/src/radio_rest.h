/*
 * When a node no server uses turns its Bluetooth off (radio.h,
 * protocol/tunnel.md §13 key 0x11): a device connected to it would reach
 * nobody, and couldn't connect in another room.
 *
 * Pure: no SDK headers, so it is unit tested on the host.
 */
#ifndef RADIO_REST_H
#define RADIO_REST_H

#include <stdbool.h>
#include <stdint.h>

enum {
    RADIO_REST_DEFAULT_S = 30,
    RADIO_REST_NEVER     = 0,
    RADIO_REST_MIN_S     = 5, // the link over USB takes 3 s to be missed
    RADIO_REST_MAX_S     = 3600,
};

static inline bool radio_rest_valid(uint16_t seconds)
{
    return seconds == RADIO_REST_NEVER ||
           (seconds >= RADIO_REST_MIN_S && seconds <= RADIO_REST_MAX_S);
}

// Whether Bluetooth should rest at `now_ms`. `served`: a server is linked
// now. `served_ms`, kept by the caller, is when one last was (0 at start-up).
static inline bool radio_rest_due(bool served, uint16_t seconds, uint32_t now_ms,
                                  uint32_t *served_ms)
{
    if (served) {
        *served_ms = now_ms;
    }
    return seconds != RADIO_REST_NEVER && now_ms - *served_ms >= (uint32_t)seconds * 1000;
}

#endif
