/*
 * Waking a sleeping Switch 2 (protocol/tunnel.md §24): the console listens for the advertisement its own controllers
 * send when a button is pressed, and wakes for one from an address it knows. The node sends that advertisement under
 * the controller's address. Its own address and its connections stay as they are.
 */

#ifndef SWITCH2_WAKE_H
#define SWITCH2_WAKE_H

#include <stdbool.h>
#include <stdint.h>

#include "tunnel_msg.h"

#if BLUETEETH_USB_LINK

// Call once before the radio starts.
void switch2_wake_init(void);

// SWITCH2_WAKE from the service: SWITCH2_WAKE_DONE follows, at once or after some seconds.
void switch2_wake(const tunnel_switch2_wake_t *wake);

// A Switch 2 controller's advertisement for the console `host`: told to the service, at most once a second.
void switch2_wake_heard(const uint8_t address[6], uint16_t product_id, const uint8_t host[6], int8_t rssi);

#else // no service to tell

static inline void switch2_wake_heard(const uint8_t address[6], uint16_t product_id, const uint8_t host[6],
                                      int8_t rssi)
{
    (void)address, (void)product_id, (void)host, (void)rssi;
}

#endif

#endif // SWITCH2_WAKE_H
