/*
 * Whether this node takes Bluetooth connections at all: the Nodes page's
 * "disable" switch (docs/gui-plan.md §9). Off powers the Bluetooth
 * controller down, dropping every connection; Wi-Fi and the tunnel carry on.
 * Kept in flash, so a disabled node stays disabled across restarts even
 * before the service talks to it.
 */
#ifndef BLUETEETH_RADIO_H
#define BLUETEETH_RADIO_H

#include <stdbool.h>

// Powers Bluetooth on at start-up unless it was switched off. Call where
// identity_power_on() was called.
void radio_start(void);

// Switches Bluetooth on or off and remembers it. Returns whether it changed.
bool radio_set_enabled(bool enabled);

// The owner's switch: whether this node is to take connections.
bool radio_enabled(void);

// Turns Bluetooth off once no server has been linked for the time in the
// node's settings (key 0x11), so its devices connect in another room, and on
// again when one is. Call every second or so, and as soon as a server is
// there. Doesn't touch the switch.
void radio_rest_check(bool served);

// Whether Bluetooth is on now: switched on, and not resting.
bool radio_running(void);

// Powers Bluetooth off and on again, so a newly stored identity takes
// effect; every connection drops. Returns false, doing nothing, if Bluetooth
// is switched off or not started yet (it starts with the stored identity).
bool radio_restart(void);

#if BLUETEETH_TX_POWER
// Gives the radio the stored transmit power (node_settings_tx_power()): right
// after it starts, for everything, and when the setting changes, for new LE
// connections (Classic takes a new power only before it first transmits, so
// after a restart). In the platform code (esp32/main/tx_power_esp32.c).
void radio_tx_power_apply(bool starting);
#endif

// What radio_start() read from flash (get_tag result and value), for diagnostics.
void radio_start_report(int *read, int *value);

#endif
