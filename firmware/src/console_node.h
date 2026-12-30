/*
 * A node plugged into a game console (docs/console-usb-plan.md §3.1): its USB
 * port is four wired Pro Controllers (console_usb.h) in place of the serial
 * console and the tunnel, and the service says over Wi-Fi what each holds
 * (console_slots.h, protocol/tunnel.md §23).
 *
 * The node setting "USB port" (§13 key 0x12) chooses it, from the next start.
 * Everything runs on the BTstack run loop.
 */

#ifndef CONSOLE_NODE_H
#define CONSOLE_NODE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Reads the setting and gets the controllers ready. Call once, before USB
// starts. Returns whether the port is a console's.
bool console_node_init(void);

// Whether the USB port is a console's, since start-up.
bool console_node_on(void);

// Whether the console is using the USB port: there, and awake.
bool console_node_in_use(void);

// Services USB, and tells the service what has changed. usb_link.c calls it
// at every USB interrupt and every 10 ms at least.
void console_node_task(void);

// CONSOLE_INPUT, from the link or a datagram: only taken in, so an lwIP
// callback may call it. False if it's malformed or the port isn't a console's.
bool console_node_on_input(const uint8_t *payload, size_t length);

// A service opened its session: nobody plays until it says so.
void console_node_on_sync(void);

// The button's way back (bootsel.c): the port is a computer's again, and the
// node restarts. Nothing if it is one already.
void console_node_leave(void);

#endif
