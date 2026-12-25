/*
 * RADIO_STATS once a second: the adapter's traffic, what it hears, and which channels each connection avoids
 * (protocol/tunnel.md §11), for the window's Radio page.
 *
 * Bluetooth adapters have no command for how noisy the air is. The nearest is the channel map: the adapter drops the
 * channels where it met interference, so what it avoids shows where the noise is, as far as its firmware says so.
 */

#ifndef BLUETEETH_PC_RADIO_H
#define BLUETEETH_PC_RADIO_H

#include <stdint.h>

// Called often, with the time since the start.
void pc_radio_poll(uint32_t uptime_ms);

#endif // BLUETEETH_PC_RADIO_H
