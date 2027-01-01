/*
 * A node as a TV box's remote (protocol/tunnel.md §26): one Bluetooth LE device that is a keyboard,
 * media keys, a mouse and a game controller (HID over GATT), beside the node's own controllers. It
 * has an address and a bond of its own.
 */

#ifndef TV_NODE_H
#define TV_NODE_H

#include <stdbool.h>
#include <stdint.h>

#include "tunnel_frame.h"

#if BLUETEETH_TV

// Call once after hid_le_init() and before the radio starts.
void tv_node_init(void);

// TV_SET or TV_INPUT. Returns a TUNNEL_ERROR_* code, 0 if it's fine.
uint8_t tv_node_on_frame(const tunnel_frame_t *frame);

// The service starts over: nothing is held, and it's told the state.
void tv_node_on_sync(void);

// Whether `handle` is the link to the box: not one of hid_le.c's.
bool tv_node_has_link(uint16_t handle);

// Whether this is the box's address: its bond isn't a controller's.
bool tv_node_is_box(uint8_t address_type, const uint8_t address[6]);

// How many of the LE bonds are the box's: 0 or 1.
int tv_node_boxes(void);

// Whether connecting to a controller must wait: the box is being given this node's other address
// just now.
bool tv_node_busy(void);

// Somebody else wants to advertise (switch2_wake.c), or has done. Whether nothing is in its way
// yet.
bool tv_node_stand_aside(bool aside);

// The box's bond is about to go with all others.
void tv_node_bonds_cleared(void);

#else

static inline bool tv_node_has_link(uint16_t handle)
{
    (void)handle;
    return false;
}

static inline bool tv_node_is_box(uint8_t address_type, const uint8_t address[6])
{
    (void)address_type, (void)address;
    return false;
}

static inline int tv_node_boxes(void)
{
    return 0;
}

static inline bool tv_node_busy(void)
{
    return false;
}

static inline bool tv_node_stand_aside(bool aside)
{
    (void)aside;
    return true;
}

static inline void tv_node_bonds_cleared(void)
{
}

#endif

#endif // TV_NODE_H
