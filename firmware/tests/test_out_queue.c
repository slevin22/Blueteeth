/*
 * Unit tests for out_queue: what comes while a report is on its way waits, the
 * newest output report counts, and nothing sent is touched before it's done.
 */

// =============================================================================
// Includes
// =============================================================================

#include <string.h>

#include "out_queue.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

enum { OUTPUT = 2, FEATURE = 3 };

static out_queue_t queue;

static bool put(uint8_t type, uint8_t id, uint8_t value)
{
    out_report_t report = {.type = type, .id = id, .length = 1, .data = &value};
    return out_queue_put(&queue, &report, type == OUTPUT);
}

// The value of the report to send now, which is then being sent; -1 if none.
static int next(void)
{
    out_report_t report;
    if (!out_queue_next(&queue, &report)) {
        return -1;
    }
    out_queue_sending(&queue);
    return report.data[0];
}

// =============================================================================
// Tests
// =============================================================================

static void a_stop_waits_for_the_rumble_before_it(void)
{
    out_queue_init(&queue);
    CHECK(next() == -1);
    CHECK(put(OUTPUT, 3, 100));
    CHECK(next() == 100);
    CHECK(put(OUTPUT, 3, 50)); // another strength, then the stop: only that goes
    CHECK(put(OUTPUT, 3, 0));
    CHECK(next() == -1); // the first is still on its way
    out_queue_done(&queue);
    CHECK(next() == 0);
    out_queue_done(&queue);
    CHECK(next() == -1);
}

static void the_one_being_sent_isnt_touched(void)
{
    out_queue_init(&queue);
    out_report_t report;
    CHECK(put(OUTPUT, 3, 7));
    CHECK(out_queue_next(&queue, &report));
    out_queue_sending(&queue);
    CHECK(put(OUTPUT, 3, 8));
    CHECK(report.data[0] == 7);
}

static void other_reports_all_go_in_order(void)
{
    out_queue_init(&queue);
    CHECK(put(OUTPUT, 1, 1));
    CHECK(put(OUTPUT, 2, 2));
    CHECK(put(OUTPUT, 1, 3)); // not the last one waiting: after it
    CHECK(put(FEATURE, 1, 4));
    CHECK(put(FEATURE, 1, 5));
    for (int value = 1; value <= 5; value++) {
        CHECK(next() == value);
        out_queue_done(&queue);
    }
    CHECK(next() == -1);
}

static void a_full_one_refuses_and_goes_on(void)
{
    static const uint8_t LONG[255] = {9};
    out_queue_init(&queue);
    out_report_t report = {.type = FEATURE, .id = 1, .length = 255, .data = LONG};
    CHECK(out_queue_put(&queue, &report, false));
    CHECK(!out_queue_put(&queue, &report, false));
    CHECK(put(OUTPUT, 3, 1));
    CHECK(next() == 9);
    out_queue_done(&queue);
    CHECK(next() == 1);
    out_queue_done(&queue);
    out_queue_done(&queue); // nothing left: no harm
    CHECK(out_queue_put(&queue, &report, false));
}

int main(void)
{
    RUN_TEST(a_stop_waits_for_the_rumble_before_it);
    RUN_TEST(the_one_being_sent_isnt_touched);
    RUN_TEST(other_reports_all_go_in_order);
    RUN_TEST(a_full_one_refuses_and_goes_on);
    return test_harness_summary();
}
