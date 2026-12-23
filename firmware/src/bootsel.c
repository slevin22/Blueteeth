/*
 * What presses of the button do. See bootsel.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "bootsel.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "btstack.h"
#include "pairing.h"
#if BLUETEETH_WIFI
#include "node_page.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    BOOTSEL_POLL_MS  = 100,  // at most this often: on the Pico each read pauses flash access
    BOOTSEL_LONG_MS  = 2000, // held this long: cancel
    BOOTSEL_SETUP_MS = 5000, // held this long: Wi-Fi setup (node_page.h), if it's needed
};

// =============================================================================
// State
// =============================================================================

static btstack_timer_source_t bootsel_timer;
static bool                   bootsel_down;      // pressed at the last read
static bool                   bootsel_long_done; // this press already cancelled
static bool                   bootsel_setup_done; // ...and asked for Wi-Fi setup
static uint32_t               bootsel_down_ms;   // when this press began

// =============================================================================
// Helpers
// =============================================================================

static void bootsel_on_timer(btstack_timer_source_t *timer)
{
    bool pressed;
    if (bootsel_read(&pressed)) {
        uint32_t now = btstack_run_loop_get_time_ms();
        if (pressed && !bootsel_down) {
            bootsel_down       = true;
            bootsel_long_done  = false;
            bootsel_setup_done = false;
            bootsel_down_ms    = now;
        } else if (pressed && !bootsel_long_done && now - bootsel_down_ms >= BOOTSEL_LONG_MS) {
            // Acts while still held, so the light shows it at once.
            bootsel_long_done = true;
            if (!pairing_button_cancel()) {
                printf("[bootsel] long press: nothing to cancel\n");
            }
#if BLUETEETH_WIFI
        } else if (pressed && !bootsel_setup_done && now - bootsel_down_ms >= BOOTSEL_SETUP_MS) {
            bootsel_setup_done = true;
            node_page_setup_start(false);
#endif
        } else if (!pressed && bootsel_down) {
            bootsel_down = false;
            if (!bootsel_long_done) {
                pairing_button_start(); // short press
            }
        }
    }
    btstack_run_loop_set_timer(timer, BOOTSEL_POLL_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void bootsel_init(void)
{
    btstack_run_loop_set_timer_handler(&bootsel_timer, &bootsel_on_timer);
    btstack_run_loop_set_timer(&bootsel_timer, BOOTSEL_POLL_MS);
    btstack_run_loop_add_timer(&bootsel_timer);
}
