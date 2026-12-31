/*
 * Which Bluetooth packets are steps of a connection, for the window's Capture page (protocol/tunnel.md §11.1).
 *
 * A list of what may be sent, not of what may not: keys, passkeys, names, adverts and what devices send are never
 * in it, and a step that carries a key is cut off before it.
 *
 * Pure module: no SDK headers, so it is unit tested on the host.
 */

#ifndef BLUETEETH_BT_STEPS_H
#define BLUETEETH_BT_STEPS_H

#include <stddef.h>
#include <stdint.h>

enum {
    BT_STEPS_MAX = 24, // most bytes of one step

    BT_STEP_EVENT      = 1, // an HCI event
    BT_STEP_COMMAND    = 2, // an HCI command
    BT_STEP_SIGNAL_IN  = 3, // an L2CAP signal from the device: handle (2), then the signal
    BT_STEP_SIGNAL_OUT = 4, // ...and to it
};

// How many of the packet's first bytes may be sent; 0: it isn't a step.
size_t bt_steps_event(const uint8_t *event, size_t length);
size_t bt_steps_command(const uint8_t *command, size_t length);

// An ACL packet's Classic L2CAP signal, into `step` (BT_STEPS_MAX bytes); its length, or 0.
size_t bt_steps_signal(const uint8_t *acl, size_t length, uint8_t *step);

#endif // BLUETEETH_BT_STEPS_H
