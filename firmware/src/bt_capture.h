/*
 * The steps of every Bluetooth connection, sent to the service while a capture runs: the window's Capture page
 * (protocol/tunnel.md §11.1). What may be sent is bt_steps.h's list: no keys, no input.
 *
 * Without a capture nothing here runs.
 */

#ifndef BLUETEETH_BT_CAPTURE_H
#define BLUETEETH_BT_CAPTURE_H

#include <stdint.h>

#if BLUETEETH_USB_LINK

// Send steps for the next `seconds`; 0 stops.
void bt_capture(uint16_t seconds);

// A packet the node's radio carried: BTstack's packet types; `in`: 1 from the radio, 0 to it.
void bt_capture_packet(uint8_t type, uint8_t in, const uint8_t *packet, uint32_t length);

#else // no service to send them to

static inline void bt_capture_packet(uint8_t type, uint8_t in, const uint8_t *packet, uint32_t length)
{
    (void)type, (void)in, (void)packet, (void)length;
}

#endif

#endif // BLUETEETH_BT_CAPTURE_H
