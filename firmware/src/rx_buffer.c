/*
 * Receive buffer helpers. See rx_buffer.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "rx_buffer.h"

#include <string.h>

// =============================================================================
// Public API
// =============================================================================

size_t rx_buffer_consume(uint8_t *buffer, size_t used, size_t count)
{
    if (count > used) {
        count = used;
    }
    memmove(buffer, &buffer[count], used - count);
    return used - count;
}
