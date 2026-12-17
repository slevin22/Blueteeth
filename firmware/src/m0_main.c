/*
 * Blueteeth firmware, M0 bring-up image (plan §7, M0).
 *
 * Proves the toolchain and the board before any real firmware exists:
 * - blinks the LED, which is wired to the CYW43 radio rather than a GPIO;
 * - logs over USB CDC (and UART, for a future Debug Probe);
 * - starts BTstack with an HCI packet dump;
 * - reports this board's factory Bluetooth address, which M1 uses as the
 *   shared node address (plan §3.1).
 *
 * The status line repeats, so a terminal opened late still sees it.
 */

// =============================================================================
// Includes
// =============================================================================

#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "btstack.h"
#include "hci_dump_embedded_stdout.h"
#include "pico/cyw43_arch.h"
#include "pico/stdlib.h"
#include "pico/unique_id.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    M0_BLINK_HALF_PERIOD_MS = 500,
    M0_STATUS_PERIOD_MS     = 10000,
    M0_MS_PER_SECOND        = 1000,
};

// =============================================================================
// State
// =============================================================================

static btstack_timer_source_t                 m0_blink_timer;
static btstack_timer_source_t                 m0_status_timer;
static btstack_packet_callback_registration_t m0_hci_registration;

static bool      m0_led_on;
static bool      m0_bluetooth_ready;
static bd_addr_t m0_bluetooth_address;

// =============================================================================
// Helpers
// =============================================================================

static void m0_print_status(void)
{
    char board_id[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(board_id, sizeof board_id);

    uint32_t uptime_s = btstack_run_loop_get_time_ms() / M0_MS_PER_SECOND;
    printf("[m0] board %s, unique ID %s, uptime %" PRIu32 " s\n", BLUETEETH_BOARD_NAME, board_id,
           uptime_s);

    if (m0_bluetooth_ready) {
        printf("[m0] Bluetooth address %s\n", bd_addr_to_str(m0_bluetooth_address));
    } else {
        printf("[m0] Bluetooth not ready yet\n");
    }
}

static void m0_start_timer(btstack_timer_source_t *timer, uint32_t period_ms)
{
    btstack_run_loop_set_timer(timer, period_ms);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void m0_on_blink(btstack_timer_source_t *timer)
{
    m0_led_on = !m0_led_on;
    cyw43_arch_gpio_put(CYW43_WL_GPIO_LED_PIN, m0_led_on);
    m0_start_timer(timer, M0_BLINK_HALF_PERIOD_MS);
}

static void m0_on_status(btstack_timer_source_t *timer)
{
    m0_print_status();
    m0_start_timer(timer, M0_STATUS_PERIOD_MS);
}

static void m0_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;

    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    if (hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE) {
        return;
    }
    if (btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
        return;
    }

    gap_local_bd_addr(m0_bluetooth_address);
    m0_bluetooth_ready = true;
    m0_print_status();
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    stdio_init_all();
    printf("[m0] Blueteeth M0 bring-up\n");

    // Also starts BTstack on the CYW43 transport, because pico_btstack_cyw43
    // is linked.
    if (cyw43_arch_init() != 0) {
        printf("[m0] CYW43 init failed; halting\n");
        return 1;
    }

#if BLUETEETH_DEBUG_HCI_DUMP
    hci_dump_init(hci_dump_embedded_stdout_get_instance());
#endif

    m0_hci_registration.callback = &m0_on_hci_event;
    hci_add_event_handler(&m0_hci_registration);

    btstack_run_loop_set_timer_handler(&m0_blink_timer, &m0_on_blink);
    btstack_run_loop_set_timer_handler(&m0_status_timer, &m0_on_status);
    m0_start_timer(&m0_blink_timer, M0_BLINK_HALF_PERIOD_MS);
    m0_start_timer(&m0_status_timer, M0_STATUS_PERIOD_MS);

    hci_power_control(HCI_POWER_ON);
    btstack_run_loop_execute();
    return 0;
}
