/*
 * Tracing a connect on the PC node: what the adapter hears before and after a connection attempt, from every device.
 *
 * Test tools only. Nothing here keeps an address past the run, and nothing is logged with an address or a name:
 * devices are labelled A, B, C... for the length of one run.
 */

#ifndef BLUETEETH_PC_TRACE_H
#define BLUETEETH_PC_TRACE_H

#include <stdbool.h>
#include <stdint.h>

// Registers for advertising reports. Call once, after the stack's init.
void pc_trace_init(void);

// "pc connectloop N": N cycles of: scan 2 s, stop scanning, connect to an address no device uses for 1 s (as a retry
// would), cancel, scan again as hid_le.c does for 2 s. Counts the adverts from all devices each time and prints a
// line for each step with the time of day. With the usb log on (pc usblog on) the commands and events show too.
void pc_trace_connect_loop(int cycles);

// The devices heard since the last reset, as labels with event type, address type, last signal strength and count.
void pc_trace_print_devices(const char *title);
void pc_trace_reset(void);

// Capture for presses: with it on, the first connect of a press prints the devices heard since the last reset
// (labelled; the bonded controller is marked), clears the counts, and 25 s later prints the devices heard since.
// Called by pc_connect.c when a connection is started.
void pc_trace_capture_set(bool on);
void pc_trace_connect_started(void);

#endif // BLUETEETH_PC_TRACE_H
