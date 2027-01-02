/*
 * Headphones to listen for (protocol/tunnel.md §25, AUDIO_WATCH): many say
 * over Bluetooth LE that they are on, while the sound goes over Classic.
 * They don't look for a node, so the service calls them once they're heard.
 *
 * Their LE address often is a random one that changes, so they are known by
 * their Classic address if they use it there too, else by their name.
 *
 * Pure module: no SDK headers, so it is unit tested on the host. Times are
 * milliseconds that wrap round.
 */

#ifndef AUDIO_WATCH_H
#define AUDIO_WATCH_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    AUDIO_WATCH_MOST     = 8,
    AUDIO_WATCH_NAME     = 29,   // the longest an advert has room for
    AUDIO_WATCH_EVERY_MS = 1000, // each is reported this often at most
};

// =============================================================================
// Public API
// =============================================================================

// AUDIO_WATCH: the ones to listen for, instead of those before. False, and
// nothing changes, if it's cut short or has too many.
bool audio_watch_set(const uint8_t *payload, size_t length);

// An advert or scan response was heard: how many of them it may be from and
// are due a report, and which (indexes). More than one if they share a name.
size_t audio_watch_heard(const uint8_t address[6], bool public_address, const uint8_t *advert,
                         size_t length, uint32_t now_ms, uint8_t which[AUDIO_WATCH_MOST]);

// The Classic address of one of those.
const uint8_t *audio_watch_address(uint8_t which);

#endif // AUDIO_WATCH_H
