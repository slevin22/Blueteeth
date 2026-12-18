/*
 * Keyboard input for the PC node, in place of BTstack's btstack_stdin_windows.c.
 *
 * Reads standard input line by line on its own thread and hands it to the run loop. A line starting with "pc "
 * goes to the PC node's own command handler; any other line is given to the console (console.c) one character at
 * a time, as the serial console would get it. When input ends (a pipe closed, no console) the node keeps running.
 */

#ifndef BLUETEETH_PC_STDIN_H
#define BLUETEETH_PC_STDIN_H

#include <stdbool.h>

// The handler for "pc <text>" lines; it gets the text after "pc ".
void pc_stdin_set_command_handler(void (*handler)(const char *text));

// Read lines appended to this file (from its start) instead of standard input; for tests driven by a script.
void pc_stdin_follow_file(const char *path);

// Whether standard input is an interactive console.
bool pc_stdin_is_console(void);

#endif // BLUETEETH_PC_STDIN_H
