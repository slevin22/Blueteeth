/*
 * A receive buffer's bytes being used up from the front (net_link.c).
 *
 * Pure module: no SDK headers, so it is unit tested on the host.
 */

#ifndef RX_BUFFER_H
#define RX_BUFFER_H

#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Drops the first `count` of the `used` bytes in `buffer`, moving the rest
// to the front, and returns how many are left. A `count` over `used` (the
// buffer emptied meanwhile) drops them all.
size_t rx_buffer_consume(uint8_t *buffer, size_t used, size_t count);

#endif // RX_BUFFER_H
