/*
 * Keyboard input for the PC node. See pc_stdin.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_stdin.h"

#include <Windows.h>
#include <string.h>

#include "btstack_run_loop.h"
#include "btstack_stdin.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_STDIN_CHUNK = 128, // bytes read at once
    PC_STDIN_LINE  = 160, // longest line kept (the console's import line is the longest it takes)

    PC_STDIN_FOLLOW_MS = 50, // how often a followed file is looked at for new lines
};

static const char PC_STDIN_PREFIX[] = "pc ";

// =============================================================================
// State
// =============================================================================

static btstack_data_source_t pc_stdin_source;
static HANDLE                pc_stdin_processed; // set by the run loop when it has taken the chunk
static HANDLE                pc_stdin_thread;
static char                  pc_stdin_chunk[PC_STDIN_CHUNK];
static DWORD                 pc_stdin_chunk_length;
static bool                  pc_stdin_ended;
static char                  pc_stdin_follow_path[MAX_PATH];
static char                  pc_stdin_line[PC_STDIN_LINE];
static size_t                pc_stdin_line_length;
static bool                  pc_stdin_line_overflow;
static void (*pc_stdin_console_handler)(char c);
static void (*pc_stdin_command_handler)(const char *text);

// =============================================================================
// Helpers
// =============================================================================

static void pc_stdin_end_of_line(void)
{
    pc_stdin_line[pc_stdin_line_length] = '\0';
    if (!pc_stdin_line_overflow && strncmp(pc_stdin_line, PC_STDIN_PREFIX, sizeof PC_STDIN_PREFIX - 1) == 0) {
        if (pc_stdin_command_handler != NULL) {
            pc_stdin_command_handler(pc_stdin_line + sizeof PC_STDIN_PREFIX - 1);
        }
    } else if (pc_stdin_console_handler != NULL && !pc_stdin_line_overflow) {
        for (size_t i = 0; i < pc_stdin_line_length; i++) {
            pc_stdin_console_handler(pc_stdin_line[i]);
        }
        pc_stdin_console_handler('\n');
    }
    memset(pc_stdin_line, 0, sizeof pc_stdin_line); // an import line holds keys
    pc_stdin_line_length   = 0;
    pc_stdin_line_overflow = false;
}

static void pc_stdin_take(char c)
{
    if (c == '\r') {
        return;
    }
    if (c == '\n') {
        pc_stdin_end_of_line();
        return;
    }
    if (pc_stdin_line_length + 1 >= sizeof pc_stdin_line) {
        pc_stdin_line_overflow = true;
        return;
    }
    pc_stdin_line[pc_stdin_line_length++] = c;
}

// =============================================================================
// Callbacks
// =============================================================================

// On the run loop.
static void pc_stdin_process(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)source;
    (void)type;
    for (DWORD i = 0; i < pc_stdin_chunk_length; i++) {
        pc_stdin_take(pc_stdin_chunk[i]);
    }
    pc_stdin_chunk_length = 0;
    if (!pc_stdin_ended) {
        SetEvent(pc_stdin_processed);
    }
}

// On the reader thread.
static DWORD WINAPI pc_stdin_reader(LPVOID unused)
{
    (void)unused;
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    if (pc_stdin_follow_path[0] != '\0') {
        input = CreateFileA(pc_stdin_follow_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                            OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    }
    for (;;) {
        DWORD length = 0;
        bool  read   = ReadFile(input, pc_stdin_chunk, sizeof pc_stdin_chunk, &length, NULL);
        if (read && length == 0 && pc_stdin_follow_path[0] != '\0') {
            Sleep(PC_STDIN_FOLLOW_MS); // end of the file so far: wait for more
            continue;
        }
        if (!read || length == 0) {
            pc_stdin_ended = true; // closed, or no input at all: stop reading and keep running
            return 0;
        }
        pc_stdin_chunk_length = length;
        SignalObjectAndWait(pc_stdin_source.source.handle, pc_stdin_processed, INFINITE, FALSE);
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_stdin_set_command_handler(void (*handler)(const char *text))
{
    pc_stdin_command_handler = handler;
}

void pc_stdin_follow_file(const char *path)
{
    strncpy_s(pc_stdin_follow_path, sizeof pc_stdin_follow_path, path, _TRUNCATE);
}

bool pc_stdin_is_console(void)
{
    DWORD mode;
    return GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mode) != 0;
}

// Called by the console's console_init().
void btstack_stdin_setup(void (*handler)(char c))
{
    pc_stdin_console_handler = handler;
    if (pc_stdin_thread != NULL) {
        return;
    }
    pc_stdin_source.source.handle = CreateEvent(NULL, FALSE, FALSE, NULL);
    pc_stdin_processed            = CreateEvent(NULL, FALSE, FALSE, NULL);
    btstack_run_loop_enable_data_source_callbacks(&pc_stdin_source, DATA_SOURCE_CALLBACK_READ);
    btstack_run_loop_set_data_source_handler(&pc_stdin_source, &pc_stdin_process);
    btstack_run_loop_add_data_source(&pc_stdin_source);
    pc_stdin_thread = CreateThread(NULL, 0, &pc_stdin_reader, NULL, 0, NULL);
}

void btstack_stdin_reset(void)
{
    pc_stdin_console_handler = NULL;
}
