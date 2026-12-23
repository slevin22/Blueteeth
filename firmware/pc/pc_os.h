/*
 * The few things the PC node asks of the operating system, apart from the adapter, its storage and its input:
 * pc_os_windows.c and linux/pc_os_linux.c each provide all of them.
 */

#ifndef BLUETEETH_PC_OS_H
#define BLUETEETH_PC_OS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "btstack_run_loop.h"
#include "btstack_tlv.h"

// Between the parts of a path.
#ifdef _WIN32
#define PC_OS_SEPARATOR "\\"
#else
#define PC_OS_SEPARATOR "/"
#endif

// Before anything else: what the program needs set once (Linux: files it makes are its owner's only, and a closed
// pipe is an error to handle, not a signal that ends the program).
void pc_os_init(void);

// Whether `path` is a file (not a folder).
bool pc_os_file_exists(const char *path);

// `path` (relative or not) as a full path; false when it doesn't fit.
bool pc_os_full_path(const char *path, char *full, size_t full_size);

// The folder this program is in; false when it can't be told.
bool pc_os_program_folder(char *folder, size_t folder_size);

// Has the program told, from now on, when someone wants it to end (Ctrl-C; Linux: also SIGTERM).
void pc_os_watch_for_stop(void);
bool pc_os_stop_asked(void);

// Milliseconds since some moment before the program started; wraps.
uint32_t pc_os_ticks_ms(void);

// The time of day to the millisecond, "12:34:56.789", so a line can be set against a button press or the trace.
void pc_os_time_of_day(char *text, size_t text_size);

// The date and time, "2026-12-23 12:34:56".
void pc_os_date_time(char *text, size_t text_size);

// Waits end within about 1 ms (Windows: instead of 15).
void pc_os_exact_waits(void);

// Standard output and standard error go to `descriptor`, which this closes.
bool pc_os_send_text_to(int descriptor);

// BTstack's run loop and settings file for this system.
const btstack_run_loop_t *pc_os_run_loop(void);
const btstack_tlv_t      *pc_os_open_tlv(const char *path, void **context);

#endif // BLUETEETH_PC_OS_H
