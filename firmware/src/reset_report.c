/*
 * Why the node restarted, in words. See reset_report.h.
 */

#include "reset_report.h"

#include <stdarg.h>
#include <stdio.h>
#include <string.h>

// =============================================================================
// Helpers
// =============================================================================

typedef struct {
    char  *out;
    size_t size;
    size_t used;
} reset_text_t;

static void reset_put(reset_text_t *text, const char *format, ...)
{
    if (text->size == 0 || text->used >= text->size - 1) {
        return;
    }
    va_list args;
    va_start(args, format);
    int n = vsnprintf(text->out + text->used, text->size - text->used, format, args);
    va_end(args);
    if (n < 0) {
        return;
    }
    text->used += (size_t)n;
    if (text->used > text->size - 1) {
        text->used = text->size - 1; // cut short; vsnprintf terminated it
    }
}

// The previous boot's uptime: whole seconds, or "?" if it never ticked.
static void reset_put_uptime(reset_text_t *text, const reset_entry_t *entry)
{
    if ((entry->flags & RESET_FLAG_NO_HISTORY) != 0) {
        return;
    }
    if (entry->uptime_ms == 0) {
        reset_put(text, " in the first second");
    } else {
        reset_put(text, " after %lu s", (unsigned long)(entry->uptime_ms / 1000));
    }
}

// =============================================================================
// Public API
// =============================================================================

// A restart this firmware asked for, whichever way the watchdog then fired:
// watchdog_reboot() with no delay triggers it (FORCE), but the bootrom's
// rom_reboot() with a delay, which an update uses, arms its timer (TIMER).
static const char *reset_planned_text(const reset_entry_t *entry)
{
    if ((entry->watchdog_reason & (RESET_WATCHDOG_TIMER | RESET_WATCHDOG_FORCE)) == 0) {
        return NULL;
    }
    switch (entry->planned) {
    case RESET_PLANNED_UPDATE:
        return "restart into new firmware";
    case RESET_PLANNED_CONSOLE:
        return "restart from the console";
    case RESET_PLANNED_WINDOW:
        return "restart from the Nodes page";
    default:
        return NULL;
    }
}

const char *reset_cause_text(const reset_entry_t *entry)
{
    const char *planned = reset_planned_text(entry);
    if (planned != NULL) {
        return planned;
    }
    if ((entry->watchdog_reason & RESET_WATCHDOG_TIMER) != 0) {
        uint8_t state = entry->previous_state;
        if ((state & RESET_STATE_TRIAL) != 0 && (state & RESET_STATE_CONFIRMED) == 0) {
            return "trial ran out (bootrom watchdog): back to the previous firmware";
        }
        if ((state & RESET_STATE_WATCHDOG) != 0 || (entry->flags & RESET_FLAG_OUR_WATCHDOG) != 0) {
            return "watchdog: the node stopped for 8 s";
        }
        return "watchdog ran out (not armed by this firmware)";
    }
    if ((entry->watchdog_reason & RESET_WATCHDOG_FORCE) != 0) {
        return "forced restart (bootrom, picotool or a USB reset request)";
    }
    uint32_t chip = entry->chip_reset;
    if ((chip & RESET_CHIP_BOR) != 0) {
        return "brown-out: the supply dipped";
    }
    if ((chip & RESET_CHIP_RUN_LOW) != 0) {
        return "RUN pin (reset button)";
    }
    if ((chip & (RESET_CHIP_DP_RESET_REQ | RESET_CHIP_RESCUE)) != 0) {
        return "debugger reset";
    }
    if ((chip & RESET_CHIP_GLITCH_DETECT) != 0) {
        return "glitch detector";
    }
    if ((chip & RESET_CHIP_HZD_SYS_RESET) != 0) {
        return "a core asked for a reset (SYSRESETREQ)";
    }
    if ((chip & (RESET_CHIP_WATCHDOG_RSM | RESET_CHIP_WATCHDOG_SWCORE | RESET_CHIP_WATCHDOG_POWMAN |
                 RESET_CHIP_WATCHDOG_ASYNC)) != 0) {
        return "watchdog chip reset";
    }
    if ((chip & RESET_CHIP_SWCORE_PD) != 0) {
        return "core power-down";
    }
    if ((chip & RESET_CHIP_POR) != 0) {
        return "power on";
    }
    return "unknown";
}

bool reset_expected(const reset_entry_t *entry)
{
    if (reset_planned_text(entry) != NULL) {
        return true;
    }
    if ((entry->watchdog_reason & (RESET_WATCHDOG_TIMER | RESET_WATCHDOG_FORCE)) != 0) {
        return false;
    }
    return strcmp(reset_cause_text(entry), "power on") == 0;
}

const char *reset_boot_type_text(uint8_t boot_type)
{
    switch (boot_type & (uint8_t)~RESET_BOOT_CHAINED) {
    case RESET_BOOT_NORMAL:
        return "normal";
    case RESET_BOOT_BOOTSEL:
        return "BOOTSEL";
    case RESET_BOOT_RAM_IMAGE:
        return "RAM image";
    case RESET_BOOT_FLASH_UPDATE:
        return "flash update";
    case RESET_BOOT_PC_SP:
        return "PC/SP";
    default:
        return "other";
    }
}

size_t reset_report_format(const reset_entry_t *entries, int count, uint32_t boots,
                           uint32_t unexpected, char *out, size_t size)
{
    reset_text_t text = {.out = out, .size = size, .used = 0};
    if (size == 0) {
        return 0;
    }
    out[0] = '\0';
    if (count <= 0) {
        reset_put(&text, "no reset history");
        return text.used;
    }
    const reset_entry_t *now = &entries[0];
    reset_put(&text, "boot %lu (%u.%u.%u, partition %d, %s boot%s): %s",
              (unsigned long)boots, now->version[0], now->version[1], now->version[2],
              now->partition, reset_boot_type_text(now->boot_type),
              (now->flags & RESET_FLAG_TRIAL) != 0 ? ", on trial" : "", reset_cause_text(now));
    reset_put_uptime(&text, now);
    for (int i = 1; i < count; i++) {
        reset_put(&text, i == 1 ? "; before: %s" : "; %s", reset_cause_text(&entries[i]));
        reset_put_uptime(&text, &entries[i]);
    }
    reset_put(&text, ". Unexpected resets: %lu", (unsigned long)unexpected);
    return text.used;
}
