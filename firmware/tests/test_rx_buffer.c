/*
 * Unit tests for rx_buffer: using up received bytes, never more than are
 * there (a link closed while a record was handled empties the buffer).
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdint.h>
#include <string.h>

#include "rx_buffer.h"
#include "test_harness.h"

// =============================================================================
// Tests
// =============================================================================

static void test_consume_moves_the_rest(void)
{
    uint8_t buffer[6] = {1, 2, 3, 4, 5, 6};
    size_t  used      = rx_buffer_consume(buffer, 6, 2);
    CHECK(used == 4);
    CHECK(memcmp(buffer, (const uint8_t[]){3, 4, 5, 6}, 4) == 0);
    CHECK(rx_buffer_consume(buffer, used, 4) == 0);
}

static void test_consume_clamps(void)
{
    uint8_t buffer[4] = {1, 2, 3, 4};
    CHECK(rx_buffer_consume(buffer, 0, 40) == 0); // emptied meanwhile
    CHECK(rx_buffer_consume(buffer, 3, 4) == 0);
}

// =============================================================================
// Runner
// =============================================================================

int main(void)
{
    RUN_TEST(test_consume_moves_the_rest);
    RUN_TEST(test_consume_clamps);
    return test_harness_summary();
}
