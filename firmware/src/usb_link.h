/*
 * The node's USB side (plan §7, M4): runs TinyUSB on the BTstack run loop and
 * owns the tunnel interface.
 *
 * TinyUSB runs on the same loop as BTstack, woken by every USB interrupt, so
 * Bluetooth code can write to the tunnel without locks and nothing waits for
 * a polling tick. The SDK's own background USB task is off in these images.
 *
 * Step 1 of M4: the tunnel echoes everything it receives, to prove the
 * interface end to end. The framed protocol replaces the echo in step 3.
 */

#ifndef USB_LINK_H
#define USB_LINK_H

#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Starts USB. Call first in main(), before stdio_init_all(), which expects
// TinyUSB to be running already.
void usb_link_init(void);

// Services USB until the serial console is open or timeout_ms passes, so the
// boot messages reach a terminal that was already waiting.
void usb_link_wait_for_console(uint32_t timeout_ms);

// Moves USB servicing onto the BTstack run loop. Call after cyw43_arch_init().
void usb_link_start(void);

// Prints whether the tunnel is open, and its byte counts (console `usb`).
void usb_link_print_status(void);

#endif
