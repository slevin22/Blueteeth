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
#include <string.h>

#if BLUETEETH_CONSOLE_USB
#include "console_node.h"
#endif
#include "hardware/irq.h"
#include "hardware/resets.h"
#include "hardware/structs/usb.h"
#include "link_room.h"
#include "pico/async_context.h"
#include "pico/cyw43_arch.h"
#include "pico/stdio_usb.h"
#include "pico/stdlib.h"
#include "tunnel_frame.h"
#include "tunnel_node.h"
#include "tusb.h"
#include "usb_descriptors.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    USB_LINK_TUNNEL       = 0,     // TinyUSB's index of the tunnel interface
    USB_LINK_SAFETY_US    = 10000, // runs TinyUSB even if an interrupt was missed
    USB_LINK_WAIT_STEP_MS = 1,
    USB_LINK_QUEUE_SIZE   = 8192, // frames waiting for room in TinyUSB's 512-byte buffer
};

// =============================================================================
// State
// =============================================================================

static async_context_t            *usb_link_context;
static async_when_pending_worker_t usb_link_worker;
static async_at_time_worker_t      usb_link_safety_worker;
static uint32_t                    usb_link_bytes_in;
static uint32_t                    usb_link_bytes_out;

// Silent until the service sends a frame after USB is configured
// (protocol/tunnel.md §3), so nothing piles up while no one is reading.
static bool usb_link_active;
static uint32_t usb_link_last_frame_ms; // when the service last sent a frame
// "link wifi" on the console: the service's USB frames are dropped and none
// are sent, so the node talks over Wi-Fi with its console still on USB.
// RAM only; a restart ends it.
static bool usb_link_ignored;

// Outgoing frames, whole frames only. A ring: `queue_start` is the oldest
// byte, `queue_used` how many are waiting.
static uint8_t         usb_link_queue[USB_LINK_QUEUE_SIZE];
static size_t          usb_link_queue_start;
static size_t          usb_link_queue_used;
static tunnel_reader_t usb_link_reader;

// =============================================================================
// Helpers
// =============================================================================

static void usb_link_reset(void)
{
    usb_link_active      = false;
    usb_link_queue_start = 0;
    usb_link_queue_used  = 0;
    tunnel_reader_init(&usb_link_reader);
}

// Moves queued bytes into TinyUSB's buffer, as many as fit.
static void usb_link_drain(void)
{
    while (usb_link_queue_used > 0) {
        size_t room  = tud_vendor_n_write_available(USB_LINK_TUNNEL);
        size_t run   = USB_LINK_QUEUE_SIZE - usb_link_queue_start; // up to the ring's end
        size_t count = usb_link_queue_used;
        count        = count < run ? count : run;
        count        = count < room ? count : room;
        if (count == 0) {
            break;
        }
        count = tud_vendor_n_write(USB_LINK_TUNNEL, &usb_link_queue[usb_link_queue_start],
                                   (uint32_t)count);
        if (count == 0) {
            break;
        }
        usb_link_bytes_out += (uint32_t)count;
        usb_link_queue_start = (usb_link_queue_start + count) % USB_LINK_QUEUE_SIZE;
        usb_link_queue_used -= count;
    }
    tud_vendor_n_write_flush(USB_LINK_TUNNEL);
}

static void usb_link_on_frame(const tunnel_frame_t *frame)
{
    if (usb_link_ignored) {
        return;
    }
    usb_link_active        = true;
    usb_link_last_frame_ms = to_ms_since_boot(get_absolute_time());
    tunnel_node_on_frame(frame);
}

// Hands received bytes to the frame reader, and frames to tunnel_node.
static void usb_link_receive(void)
{
    uint8_t buffer[USB_TUNNEL_PACKET];
    while (tud_vendor_n_available(USB_LINK_TUNNEL) > 0) {
        uint32_t count = tud_vendor_n_read(USB_LINK_TUNNEL, buffer, sizeof buffer);
        usb_link_bytes_in += count;
        tunnel_reader_feed(&usb_link_reader, buffer, count, &usb_link_on_frame);
    }
}

// Runs TinyUSB, then the work that depends on it. Never printf from inside a
// TinyUSB callback: printing runs TinyUSB too, and it isn't re-entrant.
static void usb_link_service(void)
{
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        console_node_task(); // no serial console and no tunnel here
        return;
    }
#endif
    tud_task();
    if (tud_cdc_available() > 0) {
        stdio_usb_call_chars_available_callback(); // wakes the console
    }
    if (!tud_vendor_n_mounted(USB_LINK_TUNNEL)) {
        if (usb_link_active || usb_link_queue_used > 0) {
            usb_link_reset();
        }
        return;
    }
    usb_link_receive();
    usb_link_drain();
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

void usb_link_leave_bus(void)
{
    reset_block(RESETS_RESET_USBCTRL_BITS);
    unreset_block_wait(RESETS_RESET_USBCTRL_BITS);
    usb_hw->muxing = USB_USB_MUXING_TO_PHY_BITS | USB_USB_MUXING_SOFTCON_BITS;
    // Also ends the PHY's isolation (RP2350), with the pull-up off.
    usb_hw->main_ctrl = USB_MAIN_CTRL_CONTROLLER_EN_BITS;
}

void usb_link_init(void)
{
    usb_link_reset();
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

void usb_link_set_ignored(bool ignored)
{
    usb_link_ignored = ignored;
    if (ignored) {
        usb_link_active = false;
    }
}

bool usb_link_service_present(void)
{
    if (usb_link_ignored) {
        return false;
    }
    enum { USB_LINK_PRESENT_MS = 3000 };
    return usb_link_active &&
           to_ms_since_boot(get_absolute_time()) - usb_link_last_frame_ms < USB_LINK_PRESENT_MS;
}

bool usb_link_send(const uint8_t *frame, size_t length)
{
    if (usb_link_ignored) {
        return false;
    }
    // Input leaves room for what must not be lost (link_room.h).
    if (!usb_link_active || !link_room_takes(USB_LINK_QUEUE_SIZE, usb_link_queue_used, length,
                                             link_room_is_input(frame, length))) {
        return false;
    }
    size_t end   = (usb_link_queue_start + usb_link_queue_used) % USB_LINK_QUEUE_SIZE;
    size_t first = USB_LINK_QUEUE_SIZE - end; // room before the ring wraps
    first        = length < first ? length : first;
    memcpy(&usb_link_queue[end], frame, first);
    memcpy(usb_link_queue, frame + first, length - first);
    usb_link_queue_used += length;
    usb_link_drain();
    return true;
}

void usb_link_print_status(void)
{
    printf("[usb] tunnel %s, %s; %lu bytes in, %lu out, %u queued, %lu junk bytes skipped\n",
           tud_vendor_n_mounted(USB_LINK_TUNNEL) ? "configured" : "not configured",
           usb_link_active ? "service talking" : "waiting for the service",
           (unsigned long)usb_link_bytes_in, (unsigned long)usb_link_bytes_out,
           (unsigned)usb_link_queue_used, (unsigned long)usb_link_reader.discarded);
    tunnel_node_print_status();
}
