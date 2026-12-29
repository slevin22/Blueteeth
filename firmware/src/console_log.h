/*
 * What the console asked its controllers, kept in flash as text: the test
 * image has no other way out while its USB port is in the console
 * (docs/tests/console-usb.md says how to read it).
 *
 * One log per start, the newest CONSOLE_LOG_COUNT kept, in a part of the flash
 * outside both firmware partitions and the pairings. Needs a 16 MB board.
 */

#ifndef CONSOLE_LOG_H
#define CONSOLE_LOG_H

// Clears the oldest log for this start (up to about half a second). Call once,
// before USB starts.
void console_log_init(void);

// Adds a line; dropped once this start's log is full.
void console_log_line(const char *format, ...) __attribute__((format(printf, 1, 2)));

// Writes what waits, one page (under 1 ms, with interrupts off) a call.
void console_log_task(void);

#endif
