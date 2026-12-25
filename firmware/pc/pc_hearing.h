/*
 * A line for the log on how much of the Bluetooth LE advertising around it the PC's adapter hears, so that it shows
 * whether it hears less while devices are connected (docs/pc-adapter-plan.md §15). Strangers' adverts will do:
 * nobody has to press anything. Counts only; no address, name or content is kept.
 *
 * Unlike the Radio page's live figures (../src/radio_counts.h) this always runs.
 */

#ifndef BLUETEETH_PC_HEARING_H
#define BLUETEETH_PC_HEARING_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// One HCI event as it came over USB. `behind`: it came after another in the same read.
void pc_hearing_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms);

// Called now and then with how many devices are connected. True when a period is over, with a line for the log in
// `text`: every 10 minutes, or once `connected` changed. One shorter than 30 s says too little and is dropped.
bool pc_hearing_tick(int connected, uint32_t now_ms, char *text, size_t text_size);

// The radio was off: what was counted up to now isn't a whole period.
void pc_hearing_restart(void);

#endif // BLUETEETH_PC_HEARING_H
