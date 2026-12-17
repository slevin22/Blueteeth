/*
 * The boot-time reset report. See resets.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "resets.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#if PICO_RP2040
#include "hardware/structs/vreg_and_chip_reset.h"
#else
#include "hardware/structs/powman.h"
#endif
#include "hardware/structs/watchdog.h"
#include "pico/bootrom.h"
#include "pico/platform.h"
#include "pico/time.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    RESETS_MAGIC   = 0x52535431, // "RST1"
    RESETS_TICK_MS = 1000,
    // What the SDK's watchdog_enable() writes to scratch[4]
    // (hardware_watchdog/watchdog.c, WATCHDOG_NON_REBOOT_MAGIC).
    RESETS_WATCHDOG_ENABLE_MARK = 0x6ab73121,
};

// =============================================================================
// State
// =============================================================================

// Survives a watchdog or software reset (not a power cycle): the SDK's
// start-up code neither loads nor zeroes .uninitialized_data.
typedef struct {
    uint32_t      magic;
    uint32_t      boots;      // since the history was last lost
    uint32_t      unexpected; // resets among them that weren't expected
    uint32_t      uptime_ms;  // this boot's, updated every second
    uint8_t       planned;    // RESET_PLANNED_*: why this boot restarts itself
    uint8_t       state;      // RESET_STATE_* this boot reached
    uint8_t       count;      // entries used
    uint8_t       reserved;
    reset_entry_t entries[RESET_REPORT_KEPT]; // newest first
    uint32_t      check;
} resets_area_t;

static resets_area_t __uninitialized_ram(resets_area);

static btstack_timer_source_t resets_timer;
static uint32_t               resets_watchdog_scratch; // raw, for `resets`

// =============================================================================
// Helpers
// =============================================================================

static uint32_t resets_checksum(void)
{
    const uint8_t *bytes = (const uint8_t *)&resets_area;
    uint32_t       hash  = 2166136261u; // FNV-1a
    for (size_t i = 0; i < offsetof(resets_area_t, check); i++) {
        hash = (hash ^ bytes[i]) * 16777619u;
    }
    return hash;
}

static void resets_seal(void)
{
    resets_area.check = resets_checksum();
}

static bool resets_valid(void)
{
    return resets_area.magic == RESETS_MAGIC && resets_area.count <= RESET_REPORT_KEPT &&
           resets_area.check == resets_checksum();
}

// The chip-level cause, as RP2350 POWMAN CHIP_RESET bits (reset_report.h).
// The RP2040 has three: power on (brown-out included: its detector resets
// through the same path), the RUN pin, and a debugger's restart.
static uint32_t resets_chip_reset(void)
{
#if PICO_RP2040
    uint32_t raw  = vreg_and_chip_reset_hw->chip_reset;
    uint32_t chip = 0;
    if ((raw & VREG_AND_CHIP_RESET_CHIP_RESET_HAD_POR_BITS) != 0) {
        chip |= RESET_CHIP_POR;
    }
    if ((raw & VREG_AND_CHIP_RESET_CHIP_RESET_HAD_RUN_BITS) != 0) {
        chip |= RESET_CHIP_RUN_LOW;
    }
    if ((raw & VREG_AND_CHIP_RESET_CHIP_RESET_HAD_PSM_RESTART_BITS) != 0) {
        chip |= RESET_CHIP_DP_RESET_REQ;
    }
    return chip;
#else
    return powman_hw->chip_reset;
#endif
}

// The bootrom's boot type, partition and trial flag. The RP2040's bootrom
// has none of them: always a normal boot from the one image.
static void resets_boot_info(reset_entry_t *entry)
{
    entry->partition = -1;
#if !PICO_RP2040
    boot_info_t info;
    if (rom_get_boot_info(&info)) {
        entry->boot_type = info.boot_type;
        entry->partition = info.partition;
        if ((info.tbyb_and_update_info & BOOT_TBYB_AND_UPDATE_FLAG_BUY_PENDING) != 0) {
            entry->flags |= RESET_FLAG_TRIAL;
        }
    }
#endif
}

static void resets_on_tick(btstack_timer_source_t *timer)
{
    resets_area.uptime_ms = to_ms_since_boot(get_absolute_time());
    resets_seal();
    btstack_run_loop_set_timer(timer, RESETS_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void resets_init(void)
{
    reset_entry_t entry;
    memset(&entry, 0, sizeof entry);
    entry.watchdog_reason   = (uint8_t)(watchdog_hw->reason & 0x3);
    entry.chip_reset        = resets_chip_reset();
    resets_watchdog_scratch = watchdog_hw->scratch[4];
    if (resets_watchdog_scratch == RESETS_WATCHDOG_ENABLE_MARK) {
        entry.flags |= RESET_FLAG_OUR_WATCHDOG;
    }
    resets_boot_info(&entry);
    entry.version[0] = BLUETEETH_VERSION_MAJOR;
    entry.version[1] = BLUETEETH_VERSION_MINOR;
    entry.version[2] = BLUETEETH_VERSION_PATCH;

    if (resets_valid()) {
        entry.uptime_ms      = resets_area.uptime_ms;
        entry.planned        = resets_area.planned;
        entry.previous_state = resets_area.state;
        resets_area.boots++;
    } else {
        memset(&resets_area, 0, sizeof resets_area);
        resets_area.magic = RESETS_MAGIC;
        resets_area.boots = 1;
        entry.flags |= RESET_FLAG_NO_HISTORY;
    }
    if (!reset_expected(&entry)) {
        resets_area.unexpected++;
    }
    memmove(&resets_area.entries[1], &resets_area.entries[0],
            sizeof(reset_entry_t) * (RESET_REPORT_KEPT - 1));
    resets_area.entries[0] = entry;
    if (resets_area.count < RESET_REPORT_KEPT) {
        resets_area.count++;
    }
    resets_area.uptime_ms = 0;
    resets_area.planned   = RESET_PLANNED_NONE;
    resets_area.state     = (entry.flags & RESET_FLAG_TRIAL) != 0 ? RESET_STATE_TRIAL : 0;
    resets_seal();
}

void resets_start(void)
{
    btstack_run_loop_set_timer_handler(&resets_timer, &resets_on_tick);
    btstack_run_loop_set_timer(&resets_timer, RESETS_TICK_MS);
    btstack_run_loop_add_timer(&resets_timer);
}

void resets_note(uint8_t state)
{
    resets_area.state |= state;
    resets_seal();
}

void resets_planned(uint8_t why)
{
    resets_area.planned   = why;
    resets_area.uptime_ms = to_ms_since_boot(get_absolute_time());
    resets_seal();
}

bool resets_report(char *text, size_t size)
{
    reset_report_format(resets_area.entries, resets_area.count, resets_area.boots,
                        resets_area.unexpected, text, size);
    return resets_area.count > 0 && !reset_expected(&resets_area.entries[0]);
}

void resets_print(void)
{
    char text[240];
    resets_report(text, sizeof text);
    printf("[resets] %s\n", text);
    for (int i = 0; i < resets_area.count; i++) {
        const reset_entry_t *e = &resets_area.entries[i];
        printf("[resets] %s%d: %s; watchdog reason %u%s, chip reset 0x%08lx, %s boot (0x%02x), "
               "partition %d%s, firmware %u.%u.%u; previous boot ran %lu ms, planned %u, "
               "reached 0x%02x (trial %u, confirmed %u, watchdog %u, service %u)%s\n",
               i == 0 ? "this boot" : "boot -", i == 0 ? 0 : i, reset_cause_text(e),
               e->watchdog_reason, (e->flags & RESET_FLAG_OUR_WATCHDOG) ? " (watchdog_enable's mark)" : "",
               (unsigned long)e->chip_reset, reset_boot_type_text(e->boot_type), e->boot_type,
               e->partition, (e->flags & RESET_FLAG_TRIAL) ? ", on trial" : "", e->version[0],
               e->version[1], e->version[2], (unsigned long)e->uptime_ms, e->planned,
               e->previous_state, (e->previous_state & RESET_STATE_TRIAL) != 0,
               (e->previous_state & RESET_STATE_CONFIRMED) != 0,
               (e->previous_state & RESET_STATE_WATCHDOG) != 0,
               (e->previous_state & RESET_STATE_SERVICE) != 0,
               (e->flags & RESET_FLAG_NO_HISTORY) ? "; no history from before" : "");
    }
    printf("[resets] watchdog scratch[4] at boot 0x%08lx; this boot so far: reached 0x%02x\n",
           (unsigned long)resets_watchdog_scratch, resets_area.state);
}
