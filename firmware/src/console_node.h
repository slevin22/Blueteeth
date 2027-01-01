/*
 * A node plugged into a game console (docs/console-usb-plan.md §3.1): its USB
 * port is up to four controllers (console_usb.h) in place of the serial
 * console and the tunnel, and the service says over Wi-Fi what each holds
 * (console_slots.h, protocol/tunnel.md §23).
 *
 * The node setting "USB port" (§13 key 0x12) chooses it, from the next start,
 * and key 0x13 what the controllers are.
 * Everything runs on the BTstack run loop.
 */

#ifndef CONSOLE_NODE_H
#define CONSOLE_NODE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "light_plan.h"
#include "pro_pad.h"

// Reads the setting and gets the controllers ready. Call once, before USB
// starts. Returns whether the port is a console's.
bool console_node_init(void);

// Whether the USB port is a console's, since start-up.
bool console_node_on(void);

// Whether the console is using the USB port: there, and awake.
bool console_node_in_use(void);

// Whether somebody plays on the console, whichever node their controller is
// connected to.
bool console_node_played(void);

// What is at the console's end: the USB port, or a Bluetooth link (pad_node.c). For controller
// `pad`, as console_usb.h has it.
typedef struct {
    bool (*attached)(void);
    bool (*asleep)(void);
    bool (*asked)(uint8_t pad);
    uint8_t (*lights)(uint8_t pad);
    bool (*rumble)(uint8_t pad, uint8_t rumble[PRO_RUMBLE_SIZE], uint8_t motors[2]);
} console_side_t;

// Has `side` in place of the USB port, which stays a computer's: console_node_on() is false.
// `side` must stay, and calls console_node_task(), and these for each report.
void console_node_use(const console_side_t *side);
bool console_node_load(uint8_t pad, pro_pad_state_t *state); // what is held; whether somebody plays
void console_node_sent(uint8_t pad);                         // the console has it

// Services USB, and tells the service what has changed. usb_link.c calls it
// at every USB interrupt and every 10 ms at least.
void console_node_task(void);

// CONSOLE_INPUT, from the link or a datagram: only taken in, so an lwIP
// callback may call it. False if it's malformed or the port isn't a console's.
bool console_node_on_input(const uint8_t *payload, size_t length);

// A service opened its session: nobody plays until it says so.
void console_node_on_sync(void);

// The button, held 10 s (bootsel.c): switches the USB port between computer
// and console, and has the light confirm it. A console's node restarts as a
// computer's after that. A computer's becomes a console's the next time it
// starts, so it can be unplugged and put in the console: one that had seen it
// as a computer's node ignores it until it's unplugged. Refused, with a line in
// the service's log, while Wi-Fi doesn't work.
void console_node_switch(void);

// Whether the light is confirming that switch: what it shows, and since when.
bool console_node_confirming(light_show_t *show, uint32_t *since_ms);

#endif
