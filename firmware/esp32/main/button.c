/*
 * The board's button while running, as the Pico's BOOTSEL (bootsel.h): a
 * short press pairs, held 2 s cancels, held 5 s opens the Wi-Fi setup
 * network if it's needed. This is the Pico's bootsel.c with the button read
 * from a GPIO (main/boards.h) instead of the flash chip select.
 */

// =============================================================================
// Includes
// =============================================================================

#include "bootsel.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "boards.h"
#include "btstack.h"
#include "driver/gpio.h"
#include "pairing.h"
#include "ota.h"
#include "node_page.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    BOOTSEL_POLL_MS = 100,  // at most this often: each read pauses flash access
    BOOTSEL_LONG_MS = 2000, // held this long: cancel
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

// Pressed pulls the pin low.
static bool bootsel_read(void)
{
    return gpio_get_level(BOARD_BUTTON_GPIO) == 0;
}

static void bootsel_on_timer(btstack_timer_source_t *timer)
{
    bool skip = false; // a GPIO read doesn't touch the flash
    if (!skip) {
        uint32_t now     = btstack_run_loop_get_time_ms();
        bool     pressed = bootsel_read();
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
        } else if (pressed && !bootsel_setup_done && now - bootsel_down_ms >= BOOTSEL_SETUP_MS) {
            bootsel_setup_done = true;
            node_page_setup_start(false);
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
    gpio_config_t pin = {
        .pin_bit_mask = 1ULL << BOARD_BUTTON_GPIO,
        .mode         = GPIO_MODE_INPUT,
        .pull_up_en   = GPIO_PULLUP_DISABLE, // the board's own (GPIO 34-39 have none)
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type    = GPIO_INTR_DISABLE,
    };
    gpio_config(&pin);
    btstack_run_loop_set_timer_handler(&bootsel_timer, &bootsel_on_timer);
    btstack_run_loop_set_timer(&bootsel_timer, BOOTSEL_POLL_MS);
    btstack_run_loop_add_timer(&bootsel_timer);
}
