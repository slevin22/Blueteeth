/*
 * Whether this node takes Bluetooth connections at all: the Nodes page's
 * "disable" switch (docs/gui-plan.md §9). Off powers the Bluetooth
 * controller down, dropping every connection; Wi-Fi and the tunnel carry on.
 * Kept in flash, so a disabled node stays disabled across restarts even
 * before the service talks to it.
 */
#ifndef ROAMBA_RADIO_H
#define ROAMBA_RADIO_H

#include <stdbool.h>

// Powers Bluetooth on at start-up unless it was switched off. Call where
// identity_power_on() was called.
void radio_start(void);

// Switches Bluetooth on or off and remembers it. Returns whether it changed.
bool radio_set_enabled(bool enabled);

bool radio_enabled(void);

// What radio_start() read from flash (get_tag result and value), for diagnostics.
void radio_start_report(int *read, int *value);

#endif
