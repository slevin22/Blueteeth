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

bool radio_enabled(void);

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
