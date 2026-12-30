/*
 * The node's USB side (plan §7, M4): runs TinyUSB on the BTstack run loop and
 * owns the tunnel interface.
 *
 * TinyUSB runs on the same loop as BTstack, woken by every USB interrupt, so
 * Bluetooth code can write to the tunnel without locks and nothing waits for
 * a polling tick. The SDK's own background USB task is off in these images.
 *
 * The tunnel carries the framed protocol (protocol/tunnel.md); usb_link
 * moves bytes and finds frames, and tunnel_node acts on them.
 */

#ifndef USB_LINK_H
#define USB_LINK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Starts USB. Call first in main(), before stdio_init_all(), which expects
// TinyUSB to be running already. On a console's node (console_node.h), call it
// just before usb_link_start(): the console expects answers at once.
void usb_link_init(void);

// Lets go of the bus, so the host sees this device leave. A restart alone
// doesn't show: the chip holds the USB pull-up as it was until the controller
// is set up again, and then it's back within microseconds. A console that had
// given up on the node as a computer's never looked again. Call before
// usb_link_init(), at least 100 ms ahead.
void usb_link_leave_bus(void);

// Services USB until the serial console is open or timeout_ms passes, so the
// boot messages reach a terminal that was already waiting.
void usb_link_wait_for_console(uint32_t timeout_ms);

// Moves USB servicing onto the BTstack run loop. Call after cyw43_arch_init().
void usb_link_start(void);

// Queues one whole frame to send. Returns false, sending nothing, if the
// service hasn't spoken since USB was configured or the queue is full.
bool usb_link_send(const uint8_t *frame, size_t length);

// Whether the service has sent a frame over USB in the last few seconds (it
// pings several times a second), so the Wi-Fi link should stay off.
bool usb_link_service_present(void);

// Troubleshooting (console "link wifi" / "link usb"): ignore the service on
// USB until the next restart, so the tunnel goes over Wi-Fi.
void usb_link_set_ignored(bool ignored);

// Prints the tunnel's state and counts (console `usb`).
void usb_link_print_status(void);

#endif
