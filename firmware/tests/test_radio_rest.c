/*
 * Unit tests for radio_rest: when a node without a server turns its Bluetooth
 * off, and on again.
 */

#include "radio_rest.h"
#include "test_harness.h"

static void it_rests_after_the_time_without_a_server(void)
{
    uint32_t served = 0;
    CHECK(!radio_rest_due(false, 30, 29999, &served)); // just started
    CHECK(radio_rest_due(false, 30, 30000, &served));
    CHECK(!radio_rest_due(true, 30, 45000, &served)); // back at once
    CHECK(!radio_rest_due(false, 30, 74999, &served)); // a short gap is nothing
    CHECK(radio_rest_due(false, 30, 75000, &served));
}

static void the_time_can_be_changed_or_turned_off(void)
{
    uint32_t served = 1000;
    CHECK(radio_rest_due(false, 5, 6000, &served));
    CHECK(!radio_rest_due(false, 3600, 6000, &served));
    CHECK(!radio_rest_due(false, RADIO_REST_NEVER, 4000000000u, &served));
    CHECK(radio_rest_valid(0) && radio_rest_valid(5) && radio_rest_valid(3600));
    CHECK(!radio_rest_valid(1) && !radio_rest_valid(4) && !radio_rest_valid(3601));
}

static void it_holds_when_the_clock_wraps(void)
{
    uint32_t served = 0xFFFFF000u;
    CHECK(!radio_rest_due(false, 30, 0x1000, &served));
    CHECK(radio_rest_due(false, 30, 0x1000 + 30000, &served));
}

int main(void)
{
    RUN_TEST(it_rests_after_the_time_without_a_server);
    RUN_TEST(the_time_can_be_changed_or_turned_off);
    RUN_TEST(it_holds_when_the_clock_wraps);
    return test_harness_summary();
}
