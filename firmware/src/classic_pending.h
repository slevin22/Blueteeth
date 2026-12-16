/*
 * Classic connection requests accepted but not complete yet (§17): which
 * device each is from, whether it's an unknown device let in to ask the
 * owner, and its class of device. Several can be in flight at once, so each
 * is kept by address and matched at CONNECTION_COMPLETE; a link that
 * completes with no entry here wasn't let in as an incoming device.
 *
 * Pure module: no SDK headers, times are passed in, so it is unit tested on
 * the host.
 */

#ifndef CLASSIC_PENDING_H
#define CLASSIC_PENDING_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    CLASSIC_PENDING_MAX = 9, // matches MAX_NR_HCI_CONNECTIONS
    // An entry this old is free again: the controller always completes (or
    // fails) an accepted request well before this.
    CLASSIC_PENDING_STALE_MS = 30000,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    bool     used;
    uint8_t  address[6];
    bool     unknown; // not paired here; the owner is asked if it pairs
    uint32_t class_of_device;
    uint32_t since_ms;
} classic_pending_entry_t;

typedef struct {
    classic_pending_entry_t entries[CLASSIC_PENDING_MAX];
} classic_pending_t;

// =============================================================================
// Public API
// =============================================================================

// Notes a request from `address` that is being accepted (replacing an older
// one from it). False: the table is full, and the request must be refused.
bool classic_pending_add(classic_pending_t *pending, const uint8_t address[6], bool unknown,
                         uint32_t now_ms);

// Records the class of device from `address`'s request, if it's pending.
void classic_pending_set_class(classic_pending_t *pending, const uint8_t address[6],
                               uint32_t class_of_device);

// Takes `address`'s entry out, into `entry`. False: none (not incoming, or
// gone stale).
bool classic_pending_take(classic_pending_t *pending, const uint8_t address[6], uint32_t now_ms,
                          classic_pending_entry_t *entry);

#endif // CLASSIC_PENDING_H
