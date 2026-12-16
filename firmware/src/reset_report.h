/*
 * Why the node restarted: the pure part of the reset report (docs/ota.md,
 * "Later the same night: extra resets after an update restart").
 *
 * resets.c reads the chip's reset registers at boot into a reset_entry_t
 * and keeps the last few in RAM that survives a reset; this module turns
 * them into words for the console and the LOG line sent at the first SYNC.
 * No hardware access, so it's tested on the host (tests/test_reset_report.c).
 */

#ifndef RESET_REPORT_H
#define RESET_REPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

// RP2350 WATCHDOG REASON bits (hardware/regs/watchdog.h).
enum {
    RESET_WATCHDOG_TIMER = 0x1, // the watchdog counted down to zero (also rom_reboot with a delay)
    RESET_WATCHDOG_FORCE = 0x2, // software triggered it (watchdog_reboot with no delay)
};

// RP2350 POWMAN CHIP_RESET bits (hardware/regs/powman.h). They describe the
// last chip-level reset only: a watchdog reset doesn't change them, so the
// watchdog's REASON is looked at first. On the RP2040, resets.c maps
// VREG_AND_CHIP_RESET's HAD_POR, HAD_RUN and HAD_PSM_RESTART onto POR,
// RUN_LOW and DP_RESET_REQ. (The WATCHDOG REASON bits are the same on both.)
#define RESET_CHIP_WATCHDOG_RSM     0x10000000u
#define RESET_CHIP_HZD_SYS_RESET    0x08000000u // a core asked (SYSRESETREQ)
#define RESET_CHIP_GLITCH_DETECT    0x04000000u
#define RESET_CHIP_SWCORE_PD        0x02000000u
#define RESET_CHIP_WATCHDOG_SWCORE  0x01000000u
#define RESET_CHIP_WATCHDOG_POWMAN  0x00800000u
#define RESET_CHIP_WATCHDOG_ASYNC   0x00400000u
#define RESET_CHIP_RESCUE           0x00200000u
#define RESET_CHIP_DP_RESET_REQ     0x00080000u // debugger
#define RESET_CHIP_RUN_LOW          0x00040000u // RUN pin (reset button)
#define RESET_CHIP_BOR              0x00020000u // brown-out
#define RESET_CHIP_POR              0x00010000u // power on

// Bootrom boot types (boot/bootrom_constants.h BOOT_TYPE_*).
enum {
    RESET_BOOT_NORMAL       = 0,
    RESET_BOOT_BOOTSEL      = 2,
    RESET_BOOT_RAM_IMAGE    = 3,
    RESET_BOOT_FLASH_UPDATE = 4,
    RESET_BOOT_PC_SP        = 0xd,
    RESET_BOOT_CHAINED      = 0x80, // flag
};

// What the previous boot said, just before it restarted on purpose.
enum {
    RESET_PLANNED_NONE    = 0,
    RESET_PLANNED_UPDATE  = 1, // into newly written firmware (ota_restart)
    RESET_PLANNED_CONSOLE = 2, // console `reboot`
    RESET_PLANNED_WINDOW  = 3, // the Nodes page's Restart
};

// How far the previous boot got (RESET_STATE_*, a bit set).
enum {
    RESET_STATE_TRIAL     = 0x01, // it was new firmware on trial
    RESET_STATE_CONFIRMED = 0x02, // ...and confirmed itself (rom_explicit_buy)
    RESET_STATE_WATCHDOG  = 0x04, // the 8 s watchdog was armed
    RESET_STATE_SERVICE   = 0x08, // the service had sent SYNC
};

// This boot (RESET_FLAG_*).
enum {
    RESET_FLAG_OUR_WATCHDOG = 0x01, // watchdog scratch[4] held watchdog_enable()'s mark
    RESET_FLAG_TRIAL        = 0x02, // the bootrom started this image on trial (buy pending)
    RESET_FLAG_NO_HISTORY   = 0x04, // nothing survived from before (power on, or RAM lost)
};

enum {
    RESET_REPORT_KEPT = 4, // boots kept, newest first
};

// =============================================================================
// Types
// =============================================================================

// One boot, as resets.c read it.
typedef struct {
    uint32_t chip_reset;      // POWMAN CHIP_RESET (RP2040: mapped onto it)
    uint32_t uptime_ms;       // how long the previous boot ran (last second it ticked)
    uint8_t  watchdog_reason; // RESET_WATCHDOG_*
    uint8_t  boot_type;       // RESET_BOOT_*
    int8_t   partition;       // the bootrom's partition, -1 none
    uint8_t  planned;         // RESET_PLANNED_* from the previous boot
    uint8_t  previous_state;  // RESET_STATE_* the previous boot reached
    uint8_t  flags;           // RESET_FLAG_*
    uint8_t  version[3];      // the firmware this boot runs
} reset_entry_t;

// =============================================================================
// Public API
// =============================================================================

// The cause in words, e.g. "watchdog: the node stopped for 8 s".
const char *reset_cause_text(const reset_entry_t *entry);

// Whether the reset was expected: power on, or a restart the node chose.
bool reset_expected(const reset_entry_t *entry);

// The boot type in words ("normal", "flash update", ...).
const char *reset_boot_type_text(uint8_t boot_type);

// The one-line report (for the LOG at the first SYNC and the boot banner),
// newest first: "boot 7 (0.11.15, partition 1): <cause> after 9 s up; before:
// <cause> after 1820 s; power on. Unexpected resets: 2". At most `size` - 1
// characters, always terminated; returns the length.
size_t reset_report_format(const reset_entry_t *entries, int count, uint32_t boots,
                           uint32_t unexpected, char *out, size_t size);

#endif // RESET_REPORT_H
