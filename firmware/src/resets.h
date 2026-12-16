/*
 * The boot-time reset report (docs/ota.md, "extra resets"): why the node restarted, kept
 * for the last RESET_REPORT_KEPT boots in RAM that a reset doesn't clear.
 *
 * At boot it reads the watchdog's REASON and scratch[4], POWMAN CHIP_RESET
 * and the bootrom's boot info (boot type, partition, trial); on the RP2040
 * (Pico W) VREG_AND_CHIP_RESET's three causes instead, and no boot info
 * (docs/boards.md). Then what the
 * previous boot left: its uptime (updated every second), the restart it
 * asked for, and how far it got (on trial, confirmed, watchdog armed,
 * service reached). A power cycle loses the history (the area is checked
 * with a magic and a checksum).
 *
 * Printed at boot and by the console's `resets`, and sent once per boot as a
 * LOG at the first SYNC (tunnel_node.c).
 */

#ifndef RESETS_H
#define RESETS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "reset_report.h"

// Reads the reset registers and moves the history on. Call first in main().
void resets_init(void);

// Starts the uptime tick. Call once the BTstack run loop is set up.
void resets_start(void);

// Records that this boot reached a RESET_STATE_* point.
void resets_note(uint8_t state);

// Called just before restarting on purpose (RESET_PLANNED_*).
void resets_planned(uint8_t why);

// The one-line report into `text`; returns whether the newest reset was
// unexpected (a watchdog timeout, brown-out, ...).
bool resets_report(char *text, size_t size);

// Prints the history (console `resets`), with the raw registers.
void resets_print(void);

#endif // RESETS_H
