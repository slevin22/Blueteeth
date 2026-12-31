/*
 * RADIO_STATS once a second while the window's Radio page is open: the radio's traffic, what it hears, and which
 * channels each connection avoids (protocol/tunnel.md §11).
 *
 * The service says every few seconds that somebody is looking. Without that the node stops by itself, and then
 * nothing here runs: no packet is looked at, no command sent.
 *
 * Bluetooth controllers have no command for how noisy the air is. The nearest is the channel map: the controller
 * drops the channels where it met interference, so what it avoids shows where the noise is, as far as its firmware
 * says so.
 */

#ifndef BLUETEETH_RADIO_WATCH_H
#define BLUETEETH_RADIO_WATCH_H

#include <stdbool.h>
#include <stdint.h>

// Send RADIO_STATS for the next `seconds`; 0 stops.
void radio_watch(uint8_t seconds);

// The packets are for bt_capture.c too, which is running or not.
void radio_watch_tap(bool on);

#endif // BLUETEETH_RADIO_WATCH_H
