/*
 * BTstack's USB transport, limited to the one adapter named at start-up
 * (pc_adapter_allow_only), with a short log of the events that came in.
 */

#ifndef BLUETEETH_PC_TRANSPORT_H
#define BLUETEETH_PC_TRANSPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "hci_transport.h"

// The transport to give hci_init().
const hci_transport_t *pc_transport_instance(void);

// The event log keeps the last 32 events without advertising reports, addresses or other bytes: when each came,
// its code, and for the few kinds that matter (connection complete, command status and complete, disconnection)
// their status. It shows whether an event reached us over USB at all.
uint32_t pc_transport_event_count(void);

// The n-th oldest event as text, its time relative to `base` (a pc_os_ticks_ms value); false when there is none.
bool pc_transport_event_text(uint32_t n, uint32_t base, char *text, size_t text_size);

void pc_transport_event_clear(void);

// Lost-event check (step A): every read on the event pipe is looked at as it came, before BTstack sees it. A read
// whose length is not 2 + its own length byte holds more than one event (or part of one); BTstack handles only the
// first, so it is given them one by one. Only codes, opcodes, statuses and counts are kept, never contents or addresses.
typedef struct {
    uint32_t reads;          // reads that completed on the event pipe
    uint32_t joined;         // reads holding more than one event
    uint32_t odd;            // reads whose first event is longer than the read (cut short)
    uint32_t later_events;   // events after the first in a joined read (BTstack alone would lose them)
    uint32_t later_answers;  // of those, command complete or command status events
    uint32_t commands_sent;  // HCI commands sent
    uint32_t answers_seen;   // command complete and command status events (not the no-opcode one)
    uint16_t packet_size;    // the event pipe's maximum packet size, 0 until known
} pc_transport_usb_stats_t;

void pc_transport_usb_stats(pc_transport_usb_stats_t *stats);
void pc_transport_usb_stats_reset(void);

// On: a line for every command sent, every command answer and every joined read.
void pc_transport_usb_log_set(bool on);

#endif // BLUETEETH_PC_TRANSPORT_H
