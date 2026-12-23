/*
 * Keyboard input for the PC node. See pc_stdin.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_stdin.h"

#ifdef _WIN32
#include <Windows.h>
#endif
#include <stdio.h>
#include <string.h>

#include "btstack_run_loop.h"
#include "btstack_stdin.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_STDIN_CHUNK = 128, // bytes read at once
    PC_STDIN_PATH  = 512,
    PC_STDIN_LINE  = 160, // longest line kept (the console's import line is the longest it takes)

    PC_STDIN_FOLLOW_MS = 50, // how often a followed file is looked at for new lines
};

static const char PC_STDIN_PREFIX[] = "pc ";

// =============================================================================
// State
// =============================================================================

static char                  pc_stdin_follow_path[PC_STDIN_PATH];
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
// Reading, as each system does it
// =============================================================================

#ifdef _WIN32
#include "pc_stdin_windows.inc"
#else
#include "linux/pc_stdin_linux.inc"
#endif

// =============================================================================
// Public API
// =============================================================================

void pc_stdin_set_command_handler(void (*handler)(const char *text))
{
    pc_stdin_command_handler = handler;
}

void pc_stdin_follow_file(const char *path)
{
    snprintf(pc_stdin_follow_path, sizeof pc_stdin_follow_path, "%s", path);
}

// Called by the console's console_init().
void btstack_stdin_setup(void (*handler)(char c))
{
    pc_stdin_console_handler = handler;
    pc_stdin_start();
}

void btstack_stdin_reset(void)
{
    pc_stdin_console_handler = NULL;
}
