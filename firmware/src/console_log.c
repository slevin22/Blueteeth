/*
 * The console test's log in flash. See console_log.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_log.h"

#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "hardware/flash.h"
#include "hardware/regs/addressmap.h"
#include "hardware/sync.h"
#include "pico/time.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    CONSOLE_LOG_OFFSET = 12 * 1024 * 1024, // past both partitions (partitions.json)
    CONSOLE_LOG_SIZE   = 16 * 1024,
    CONSOLE_LOG_COUNT  = 8,
    CONSOLE_LOG_QUIET  = 1000, // ms without a new line before a part page is written
    CONSOLE_LOG_ERASED = 0xFF,
};
#define CONSOLE_LOG_START "Blueteeth console log " // then this start's number and a newline

_Static_assert(CONSOLE_LOG_OFFSET + CONSOLE_LOG_SIZE * CONSOLE_LOG_COUNT <=
                   PICO_FLASH_SIZE_BYTES - 1024 * 1024,
               "the log needs a 16 MB board");

// =============================================================================
// State
// =============================================================================

static uint32_t console_log_base;                   // this start's log, from the start of flash
static uint8_t  console_log_text[CONSOLE_LOG_SIZE]; // all of it, as it will be
static size_t   console_log_used;
static size_t   console_log_written; // up to here it's in flash
static uint32_t console_log_last_ms;

// =============================================================================
// Helpers
// =============================================================================

// The untranslated window: the plain one shows the running partition only
// (flash_bank.c).
static const char *console_log_stored(int index)
{
    return (const char *)(XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE + CONSOLE_LOG_OFFSET +
                          (uint32_t)index * CONSOLE_LOG_SIZE);
}

// The number of a stored log, 0 if there is none.
static unsigned console_log_number(int index)
{
    char start[48];
    memcpy(start, console_log_stored(index), sizeof start - 1);
    start[sizeof start - 1] = '\0';
    unsigned number         = 0;
    if (sscanf(start, CONSOLE_LOG_START "%u", &number) != 1) {
        return 0;
    }
    return number;
}

// =============================================================================
// Public API
// =============================================================================

void console_log_init(void)
{
    unsigned newest = 0;
    unsigned oldest = UINT32_MAX;
    int      slot   = 0;
    for (int i = 0; i < CONSOLE_LOG_COUNT; i++) {
        unsigned number = console_log_number(i);
        newest          = number > newest ? number : newest;
        if (number < oldest) {
            oldest = number;
            slot   = i;
        }
    }
    console_log_base = CONSOLE_LOG_OFFSET + (uint32_t)slot * CONSOLE_LOG_SIZE;
    memset(console_log_text, CONSOLE_LOG_ERASED, sizeof console_log_text);

    uint32_t flags = save_and_disable_interrupts();
    flash_range_erase(console_log_base, CONSOLE_LOG_SIZE);
    restore_interrupts(flags);

    int length       = snprintf((char *)console_log_text, sizeof console_log_text,
                                CONSOLE_LOG_START "%u\n", newest + 1);
    console_log_used = (size_t)length;
}

void console_log_line(const char *format, ...)
{
    char     line[220];
    uint32_t now_ms = to_ms_since_boot(get_absolute_time());
    int      start  = snprintf(line, sizeof line, "%7lu ", (unsigned long)now_ms);
    va_list  args;
    va_start(args, format);
    int text = vsnprintf(&line[start], sizeof line - (size_t)start - 1, format, args);
    va_end(args);
    if (text < 0) {
        return;
    }
    size_t length  = strlen(line);
    line[length++] = '\n';
    if (console_log_used + length > sizeof console_log_text) {
        return;
    }
    memcpy(&console_log_text[console_log_used], line, length);
    console_log_used += length;
    console_log_last_ms = now_ms;
}

void console_log_task(void)
{
    size_t waiting = console_log_used - console_log_written;
    if (waiting == 0) {
        return;
    }
    // A full page at once; a part of one when it's quiet. It is written again
    // when it fills: that only clears bits, so needs no erasing.
    size_t   page   = console_log_written / FLASH_PAGE_SIZE * FLASH_PAGE_SIZE;
    uint32_t now_ms = to_ms_since_boot(get_absolute_time());
    if (console_log_used < page + FLASH_PAGE_SIZE &&
        now_ms - console_log_last_ms < CONSOLE_LOG_QUIET) {
        return;
    }
    uint32_t flags = save_and_disable_interrupts();
    flash_range_program(console_log_base + page, &console_log_text[page], FLASH_PAGE_SIZE);
    restore_interrupts(flags);
    size_t end          = page + FLASH_PAGE_SIZE;
    console_log_written = end < console_log_used ? end : console_log_used;
}
