/*
 * Unit tests for net_retry: when the node tries the service over Wi-Fi again.
 */

#include "net_retry.h"
#include "test_harness.h"

static void it_waits_before_the_next_try(void)
{
    uint32_t next = 3000;
    CHECK(!net_retry_due(true, 2999, &next));
    CHECK(net_retry_due(true, 3000, &next));
    CHECK(!net_retry_due(false, 2000, &next)); // the wait stays
    CHECK(next == 3000);
}

static void it_tries_after_weeks_on_usb(void)
{
    uint32_t next = 0;
    uint32_t now  = 0;
    for (int hours = 0; hours < 60 * 24; hours++) { // past the clock's wrap
        now += 3600u * 1000;
        CHECK(!net_retry_due(false, now, &next));
    }
    CHECK(net_retry_due(true, now + 1000, &next));
}

int main(void)
{
    RUN_TEST(it_waits_before_the_next_try);
    RUN_TEST(it_tries_after_weeks_on_usb);
    return test_harness_summary();
}
