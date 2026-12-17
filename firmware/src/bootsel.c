/*
 * The BOOTSEL button while running. See bootsel.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "bootsel.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "btstack.h"
#include "hardware/gpio.h"
#include "hardware/structs/ioqspi.h"
#include "hardware/structs/sio.h"
#include "hardware/sync.h"
#include "pairing.h"
#if BLUETEETH_OTA
#include "ota.h"
#endif
#if BLUETEETH_WIFI
#include "node_page.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    BOOTSEL_POLL_MS = 100,  // at most this often: each read pauses flash access
    BOOTSEL_LONG_MS = 2000, // held this long: cancel
    BOOTSEL_SETUP_MS = 5000, // held this long: Wi-Fi setup (node_page.h), if it's needed
    // The QSPI chip select is io_qspi pin 1 on the RP2040 and the RP2350.
    BOOTSEL_CS_PIN_INDEX = 1,
};

#if PICO_RP2040
#define BOOTSEL_CS_BIT (1u << 1)
#else
#define BOOTSEL_CS_BIT SIO_GPIO_HI_IN_QSPI_CSN_BITS
#endif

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

// The Pico SDK's get_bootsel_button (pico-examples picoboard/button): lets
// the chip select float, reads it (the button pulls it low), and gives it
// back to the flash. Runs from RAM with interrupts off, since nothing may
// run from flash meanwhile. Core 1 isn't used by this firmware.
static bool __no_inline_not_in_flash_func(bootsel_read)(void)
{
    uint32_t flags = save_and_disable_interrupts();
    hw_write_masked(&ioqspi_hw->io[BOOTSEL_CS_PIN_INDEX].ctrl,
                    GPIO_OVERRIDE_LOW << IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_LSB,
                    IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_BITS);
    for (volatile int i = 0; i < 1000; ++i) {
        // the pin settles
    }
    bool pressed = (sio_hw->gpio_hi_in & BOOTSEL_CS_BIT) == 0;
    hw_write_masked(&ioqspi_hw->io[BOOTSEL_CS_PIN_INDEX].ctrl,
                    GPIO_OVERRIDE_NORMAL << IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_LSB,
                    IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_BITS);
    restore_interrupts(flags);
    return pressed;
}

static void bootsel_on_timer(btstack_timer_source_t *timer)
{
#if BLUETEETH_OTA
    bool skip = ota_busy();
#else
    bool skip = false;
#endif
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
