/*
 * A node as a Bluetooth controller (docs/bt-console-plan.md, protocol/tunnel.md §27): one Classic
 * HID device to one console or computer, its receiver. Either a Pro Controller made from what the
 * service says is held (pro_pad.h, console_slots.h), or a device passed on as it is.
 *
 * It takes the place of everything that makes the node a host: no controller connects to it then,
 * and it has an address of its own. The node setting "USB port" (§13 key 0x12) chooses it, from the
 * next start.
 *
 * The radio stays off until the service has said what the node is: a receiver looks for the class
 * of device, which can't change while the radio is on.
 */
#ifndef PAD_NODE_H
#define PAD_NODE_H

#include <stdbool.h>
#include <stdint.h>

#include "tunnel_frame.h"

#if BLUETEETH_CONSOLE_USB

// Whether the node is one, since start-up.
bool pad_node_on(void);

// Call in place of hid_classic_init() and hid_le_init(), before the radio starts.
void pad_node_init(void);

// Whether the radio may start, and the address it has then.
bool pad_node_known(void);
void pad_node_address(uint8_t out[6]);

// PAD_SET, PAD_IDENTITY or PAD_REPORT. Returns a TUNNEL_ERROR_* code, 0 if it's fine.
uint8_t pad_node_on_frame(const tunnel_frame_t *frame);

// The service sent something, whatever it is: it's there. Once it isn't, everything is let go of.
void pad_node_heard(void);

// The service starts over: it's told the state.
void pad_node_on_sync(void);

// The node's button: a short press pairs, a long one stops that.
void pad_node_button(bool pair);

// Whether it pairs now, and whether the receiver is connected.
bool pad_node_pairing(void);
bool pad_node_linked(void);

#else

static inline bool pad_node_on(void)
{
    return false;
}

#endif

#endif // PAD_NODE_H
