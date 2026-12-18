/*
 * How the PC node connects to a bonded LE device it has just heard advertising (plan §4). The three ways are
 * chosen at run time so they can be measured against each other on the same adapter.
 *
 * hid_le.c calls pc_connect_start() in place of gap_connect(), and pc_connect_limit_ms() for how long it waits,
 * when built with BLUETEETH_PC.
 */

#ifndef BLUETEETH_PC_CONNECT_H
#define BLUETEETH_PC_CONNECT_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"

// =============================================================================
// Types
// =============================================================================

typedef enum {
    PC_CONNECT_DIRECT,     // connect to the heard address (what the other nodes do)
    PC_CONNECT_WHITE_LIST, // the same, through a white list holding only that device
    PC_CONNECT_RETRY,      // direct, but given up after 1 s instead of 10: hid_le.c scans and tries again
    PC_CONNECT_WAIT,       // a white list connect kept pending all the time, started before the device advertises
    PC_CONNECT_METHOD_COUNT,
} pc_connect_method_t;

typedef struct {
    uint32_t started;   // connections started
    uint32_t connected; // completed with success
    uint32_t failed;    // completed with an error status
    uint32_t last_ms;   // the last successful one: first command to completion event
} pc_connect_stats_t;

// =============================================================================
// Public API
// =============================================================================

// Registers for connection events. Call once, after the stack's init.
void pc_connect_init(void);

void                pc_connect_set_method(pc_connect_method_t method);
pc_connect_method_t pc_connect_method(void);
const char         *pc_connect_method_name(pc_connect_method_t method);

// Parses "direct", "list", "retry" or "wait"; false when it is none of them. The tunnel variant
// (BLUETEETH_PC_TUNNEL) takes no "wait" here or in pc_connect_set_method(): the code is compiled, never reached.
bool pc_connect_parse_method(const char *text, pc_connect_method_t *method);

// Starts a connection by the chosen method; returns the Bluetooth status of the first command (0: started).
uint8_t pc_connect_start(bd_addr_type_t address_type, const bd_addr_t address);

// The method "wait": while it is chosen and nothing else is connecting, one white list connect is kept pending in the
// controller, with no time limit, for the bonded LE devices that have a fixed address and aren't connected
// (hid_le_pc_wanted() in hid_le.c). The device is then answered by the controller itself the moment its first advert
// is heard, not after this program has seen it. It is checked about once a second and after every link change.
//
// pc_connect_wait_stop(): cancels it (hid_le.c calls this before it makes a connection of its own; the next check
// starts it again). pc_connect_wait_event(): hid_le.c asks about every LE connection complete event first; true means
// the event was the end of the standing connect (our cancel, or it failing) and hid_le.c must ignore it; `from_wait`
// is set when it is the standing connect's success. pc_connect_wait_covers(): the standing connect already waits for
// this device, so an advert from it needs no connect of its own.
void pc_connect_wait_stop(void);
bool pc_connect_wait_event(const uint8_t *packet, bool *from_wait);
bool pc_connect_wait_covers(uint8_t address_type, const uint8_t address[6]);

// Tests: `pc waitloop N` stops and restarts the standing connect N times and checks that it comes back each time;
// `pc states` asks the adapter for the LE states it can combine and prints the 8 bytes.
void pc_connect_wait_loop(int cycles);
void pc_connect_read_states(void);

// A test switch (the console's `pc ignore on|off`, off by default): while on, adverts of a bonded device are not
// answered with a connection and scanning goes on as it is. pc_connect_ignores() is asked by hid_le.c before it
// connects and says whether to skip this one; it also remembers the device, so the timing lines still log its adverts.
void pc_connect_set_ignore(bool ignore);
bool pc_connect_ignores(bd_addr_type_t address_type, const bd_addr_t address);

// How long hid_le.c waits for the connection before it cancels and scans again.
uint32_t pc_connect_limit_ms(void);

// True when `address` is the device the last connection was made to (for labelling in traces; never printed).
bool pc_connect_is_target(const uint8_t address[6]);

void pc_connect_get_stats(pc_connect_stats_t *stats);
void pc_connect_reset_stats(void);

#endif // BLUETEETH_PC_CONNECT_H
