/*
 * The PC node's link to the service: the tunnel protocol (protocol/tunnel.md) over standard input and output, in
 * place of the Pico's USB link. It provides what usb_link.h declares, so tunnel_node.c is used as it is.
 *
 * In this mode standard output carries frames only: the program's own text goes to standard error, and the
 * keyboard console is off. When the service closes the pipe the program stops.
 */

#ifndef BLUETEETH_PC_LINK_H
#define BLUETEETH_PC_LINK_H

#include <stdbool.h>

#include "usb_link.h"

// Sends the program's text (printf) to standard error and keeps standard output for frames (through a handle of
// its own, so sending the text elsewhere later, to a log file, leaves the frames alone). Call first, before
// anything is printed.
void pc_link_text_to_stderr(void);

// Starts reading frames from standard input and writing them to standard output. Call once, after the BTstack
// run loop is set up and pc_link_text_to_stderr().
void pc_link_start(void);

// Called on the run loop when the service closes its end. Set before pc_link_start().
void pc_link_set_on_closed(void (*handler)(void));

#endif // BLUETEETH_PC_LINK_H
