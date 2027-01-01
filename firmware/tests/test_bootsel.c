/*
 * Unit tests for bootsel, the button's short press, long press, Wi-Fi setup
 * and leaving a console (protocol/tunnel.md §17), with the test as the button, the timer and
 * the modules it acts on.
 */

#include <stdint.h>

#include "bootsel.h"
#include "btstack_run_loop.h"
#include "console_node.h"
#include "pad_node.h"
#include "node_page.h"
#include "pairing.h"
#include "test_harness.h"

// =============================================================================
// Stand-ins
// =============================================================================

static btstack_timer_source_t *test_timer;
static uint32_t                test_now;
static uint32_t                test_due;
static bool                    test_pressed;
static bool                    test_readable = true;
static int                     test_reads;
static int                     test_starts;
static int                     test_cancels;
static int                     test_setups;
static int                     test_switches;

void btstack_run_loop_set_timer_handler(btstack_timer_source_t *timer,
                                        void (*process)(btstack_timer_source_t *timer))
{
    timer->process = process;
}

void btstack_run_loop_set_timer(btstack_timer_source_t *timer, uint32_t ms)
{
    (void)timer;
    test_due = test_now + ms;
}

void btstack_run_loop_add_timer(btstack_timer_source_t *timer)
{
    CHECK(test_timer == NULL); // never in the list twice
    test_timer = timer;
}

uint32_t btstack_run_loop_get_time_ms(void)
{
    return test_now;
}

bool bootsel_read(bool *pressed)
{
    test_reads++;
    *pressed = test_pressed;
    return test_readable;
}

bool pairing_button_start(void)
{
    test_starts++;
    return true;
}

bool pairing_button_cancel(void)
{
    test_cancels++;
    return false;
}

bool node_page_setup_start(bool forced)
{
    CHECK(!forced); // only if Wi-Fi needs setting up
    test_setups++;
    return true;
}

bool pad_node_on(void)
{
    return false;
}

void pad_node_button(bool pair)
{
    (void)pair;
}

void console_node_switch(void)
{
    test_switches++;
}

// =============================================================================
// Helpers
// =============================================================================

static void hold(bool pressed, uint32_t ms)
{
    test_pressed = pressed;
    for (uint32_t end = test_now + ms; test_now != end;) {
        test_now++;
        if (test_timer != NULL && test_now == test_due) {
            btstack_timer_source_t *timer = test_timer;
            test_timer                    = NULL;
            timer->process(timer);
        }
    }
}

static bool acted(int starts, int cancels, int setups, int switches)
{
    bool as_expected = test_starts == starts && test_cancels == cancels && test_setups == setups &&
                       test_switches == switches;
    test_starts      = 0;
    test_cancels     = 0;
    test_setups      = 0;
    test_switches    = 0;
    return as_expected;
}

// =============================================================================
// Tests
// =============================================================================

static void a_short_press_pairs_once_let_go(void)
{
    hold(false, 1000);
    CHECK(acted(0, 0, 0, 0));
    CHECK(test_reads == 10); // every 100 ms
    hold(true, 300);
    CHECK(acted(0, 0, 0, 0));
    hold(false, 100);
    CHECK(acted(1, 0, 0, 0));
    hold(true, 1900);
    hold(false, 500);
    CHECK(acted(1, 0, 0, 0));
}

static void a_long_press_cancels_while_held(void)
{
    hold(true, 2000);
    CHECK(acted(0, 0, 0, 0));
    hold(true, 100);
    CHECK(acted(0, 1, 0, 0));
    hold(true, 2000);
    CHECK(acted(0, 0, 0, 0)); // once
    hold(false, 500);
    CHECK(acted(0, 0, 0, 0)); // and doesn't pair when let go
}

static void held_longer_it_asks_for_wifi_setup(void)
{
    hold(true, 5000);
    CHECK(acted(0, 1, 0, 0));
    hold(true, 100);
    CHECK(acted(0, 0, 1, 0));
    hold(true, 10000);
    CHECK(acted(0, 0, 0, 1)); // held past 10 s
    hold(false, 500);
    CHECK(acted(0, 0, 0, 0));
}

static void held_ten_seconds_it_switches_the_usb_port_once(void)
{
    hold(true, 10000); // seen down 100 ms in: 9.9 s so far
    CHECK(acted(0, 1, 1, 0));
    hold(true, 100);
    CHECK(acted(0, 0, 0, 1));
    hold(true, 15000);
    CHECK(acted(0, 0, 0, 0));
    hold(false, 500);
    CHECK(acted(0, 0, 0, 0));
}

static void nothing_changes_while_it_cannot_be_read(void)
{
    hold(true, 200);
    test_readable = false;
    hold(true, 5000);
    hold(false, 5000);
    CHECK(acted(0, 0, 0, 0));
    test_readable = true;
    hold(false, 100);
    CHECK(acted(1, 0, 0, 0)); // let go as far as it can tell: a short press
}

int main(void)
{
    bootsel_init();
    RUN_TEST(a_short_press_pairs_once_let_go);
    RUN_TEST(a_long_press_cancels_while_held);
    RUN_TEST(held_longer_it_asks_for_wifi_setup);
    RUN_TEST(held_ten_seconds_it_switches_the_usb_port_once);
    RUN_TEST(nothing_changes_while_it_cannot_be_read);
    return test_harness_summary();
}
