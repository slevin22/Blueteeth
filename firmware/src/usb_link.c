/*
 * The node's USB side. See usb_link.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "usb_link.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "hardware/irq.h"
#include "pico/async_context.h"
#include "pico/cyw43_arch.h"
#include "pico/stdio_usb.h"
#include "pico/stdlib.h"
#include "tusb.h"
#include "usb_descriptors.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    USB_LINK_TUNNEL       = 0,     // TinyUSB's index of the tunnel interface
    USB_LINK_SAFETY_US    = 10000, // runs TinyUSB even if an interrupt was missed
    USB_LINK_WAIT_STEP_MS = 1,
};

// =============================================================================
// State
// =============================================================================

static async_context_t            *usb_link_context;
static async_when_pending_worker_t usb_link_worker;
static async_at_time_worker_t      usb_link_safety_worker;
static uint32_t                    usb_link_bytes_in;
static uint32_t                    usb_link_bytes_out;
static uint32_t                    usb_link_bytes_dropped;

// =============================================================================
// Helpers
// =============================================================================

// Step 1: send back whatever arrived. If the host isn't reading, the transmit
// buffer fills and the rest is dropped (and counted) rather than blocking.
static void usb_link_echo(void)
{
    uint8_t buffer[USB_TUNNEL_PACKET];
    while (tud_vendor_n_available(USB_LINK_TUNNEL) > 0) {
        uint32_t count = tud_vendor_n_read(USB_LINK_TUNNEL, buffer, sizeof buffer);
        usb_link_bytes_in += count;
        uint32_t written = tud_vendor_n_write(USB_LINK_TUNNEL, buffer, count);
        usb_link_bytes_out += written;
        usb_link_bytes_dropped += count - written;
    }
    tud_vendor_n_write_flush(USB_LINK_TUNNEL);
}

// Runs TinyUSB, then the work that depends on it. Never printf from inside a
// TinyUSB callback: printing runs TinyUSB too, and it isn't re-entrant.
static void usb_link_service(void)
{
    tud_task();
    if (tud_cdc_available() > 0) {
        stdio_usb_call_chars_available_callback(); // wakes the console
    }
    if (tud_vendor_n_mounted(USB_LINK_TUNNEL)) {
        usb_link_echo();
    }
}

// =============================================================================
// Callbacks
// =============================================================================

// USB interrupt, after TinyUSB's own handler has queued the event.
static void usb_link_on_irq(void)
{
    if (usb_link_context != NULL) {
        async_context_set_work_pending(usb_link_context, &usb_link_worker);
    }
}

// Run loop.
static void usb_link_on_work(async_context_t *context, async_when_pending_worker_t *worker)
{
    (void)context;
    (void)worker;
    usb_link_service();
}

// Run loop.
static void usb_link_on_safety(async_context_t *context, async_at_time_worker_t *worker)
{
    usb_link_service();
    async_context_add_at_time_worker_in_ms(context, worker, USB_LINK_SAFETY_US / 1000);
}

// =============================================================================
// Public API
// =============================================================================

void usb_link_init(void)
{
    tusb_init();
}

void usb_link_wait_for_console(uint32_t timeout_ms)
{
    absolute_time_t until = make_timeout_time_ms(timeout_ms);
    while (!stdio_usb_connected() && !time_reached(until)) {
        tud_task();
        sleep_ms(USB_LINK_WAIT_STEP_MS);
    }
}

void usb_link_start(void)
{
    usb_link_context               = cyw43_arch_async_context();
    usb_link_worker.do_work        = &usb_link_on_work;
    usb_link_safety_worker.do_work = &usb_link_on_safety;
    async_context_add_when_pending_worker(usb_link_context, &usb_link_worker);
    async_context_add_at_time_worker_in_ms(usb_link_context, &usb_link_safety_worker,
                                           USB_LINK_SAFETY_US / 1000);
    irq_add_shared_handler(USBCTRL_IRQ, &usb_link_on_irq,
                           PICO_SHARED_IRQ_HANDLER_LOWEST_ORDER_PRIORITY);
    async_context_set_work_pending(usb_link_context, &usb_link_worker);
}

void usb_link_print_status(void)
{
    printf("[usb] tunnel %s; echoed %lu bytes in, %lu out, %lu dropped\n",
           tud_vendor_n_mounted(USB_LINK_TUNNEL) ? "open" : "closed",
           (unsigned long)usb_link_bytes_in, (unsigned long)usb_link_bytes_out,
           (unsigned long)usb_link_bytes_dropped);
}
