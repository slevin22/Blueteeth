/*
 * Unit tests for classic_pending: Classic connection requests in flight,
 * kept by address so a second request can't take over the first's entry
 * (an unknown device must never complete as a known one).
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#include "classic_pending.h"
#include "test_harness.h"

// =============================================================================
// Tests
// =============================================================================

static const uint8_t ADDRESS_A[6] = {0xA0, 1, 2, 3, 4, 5};
static const uint8_t ADDRESS_B[6] = {0xB0, 1, 2, 3, 4, 5};

static void test_two_requests_keep_their_own_entries(void)
{
    classic_pending_t pending;
    memset(&pending, 0, sizeof pending);
    // Unknown A asks first, then known B, before A's connection completes.
    CHECK(classic_pending_add(&pending, ADDRESS_A, true, 100));
    classic_pending_set_class(&pending, ADDRESS_A, 0x2508);
    CHECK(classic_pending_add(&pending, ADDRESS_B, false, 110));
    classic_pending_set_class(&pending, ADDRESS_B, 0x0540);

    classic_pending_entry_t entry;
    CHECK(classic_pending_take(&pending, ADDRESS_A, 200, &entry));
    CHECK(entry.unknown);
    CHECK(entry.class_of_device == 0x2508);
    CHECK(classic_pending_take(&pending, ADDRESS_B, 210, &entry));
    CHECK(!entry.unknown);
    CHECK(entry.class_of_device == 0x0540);
    // Each is taken once: a second completion has no entry.
    CHECK(!classic_pending_take(&pending, ADDRESS_A, 220, &entry));
}

static void test_no_entry_for_another_address(void)
{
    classic_pending_t pending;
    memset(&pending, 0, sizeof pending);
    CHECK(classic_pending_add(&pending, ADDRESS_A, false, 0));
    classic_pending_entry_t entry;
    CHECK(!classic_pending_take(&pending, ADDRESS_B, 10, &entry));
    CHECK(classic_pending_take(&pending, ADDRESS_A, 10, &entry));
}

static void test_repeated_request_replaces_its_own(void)
{
    classic_pending_t pending;
    memset(&pending, 0, sizeof pending);
    CHECK(classic_pending_add(&pending, ADDRESS_A, true, 0));
    CHECK(classic_pending_add(&pending, ADDRESS_A, true, 5));
    int used = 0;
    for (int i = 0; i < CLASSIC_PENDING_MAX; i++) {
        used += pending.entries[i].used ? 1 : 0;
    }
    CHECK(used == 1);
}

static void test_full_table_refuses_then_frees_stale(void)
{
    classic_pending_t pending;
    memset(&pending, 0, sizeof pending);
    uint8_t address[6] = {0};
    for (int i = 0; i < CLASSIC_PENDING_MAX; i++) {
        address[0] = (uint8_t)i;
        CHECK(classic_pending_add(&pending, address, false, 1000));
    }
    CHECK(!classic_pending_add(&pending, ADDRESS_A, true, 1000 + 10));
    // Stale entries are free again, and never match as incoming.
    uint32_t later = 1000 + CLASSIC_PENDING_STALE_MS;
    CHECK(classic_pending_add(&pending, ADDRESS_A, true, later));
    classic_pending_entry_t entry;
    address[0] = 1;
    CHECK(!classic_pending_take(&pending, address, later, &entry));
    CHECK(classic_pending_take(&pending, ADDRESS_A, later + 1, &entry));
    CHECK(entry.unknown);
}

static void test_time_wraps(void)
{
    classic_pending_t pending;
    memset(&pending, 0, sizeof pending);
    CHECK(classic_pending_add(&pending, ADDRESS_A, true, 0xFFFFFF00u));
    classic_pending_entry_t entry;
    CHECK(classic_pending_take(&pending, ADDRESS_A, 0x100u, &entry));
}

// =============================================================================
// Runner
// =============================================================================

int main(void)
{
    RUN_TEST(test_two_requests_keep_their_own_entries);
    RUN_TEST(test_no_entry_for_another_address);
    RUN_TEST(test_repeated_request_replaces_its_own);
    RUN_TEST(test_full_table_refuses_then_frees_stale);
    RUN_TEST(test_time_wraps);
    return test_harness_summary();
}
