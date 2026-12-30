/*
 * Firmware updates over the tunnel on the Pico (docs/ota.md): the RP2350's
 * A/B partitions and trial boot. What is taken: ota_rules.c.
 */
#include "ota.h"

#include <stdio.h>
#include <string.h>

#include "pico.h"
#include "boot/picobin.h"
#include "boot/picoboot_constants.h"
#include "boot/uf2.h"
#include "hardware/flash.h"
#include "hardware/regs/addressmap.h"
#include "hardware/structs/watchdog.h"
#include "pico/time.h"
#include "hardware/watchdog.h"
#include "mbedtls/sha256.h"
#include "pico/bootrom.h"
#include "pico/flash.h"
#include "btstack_run_loop.h"
#include "fw_image.h"
#include "fw_sign.h"
#include "ota_rules.h"
#include "resets.h"
#include "wifi.h"

#if OTA_SUPPORTED
// Bootrom scratch space for partition lookups and the trial confirmation.
static uint8_t __attribute__((aligned(4))) ota_workarea[4 * 1024];
#endif

static int8_t   ota_trial_state = -1; // this boot is a trial of a new image; -1 not read yet
static bool     ota_confirmed; // ...and it has been confirmed
static bool     ota_active;    // an update is being received
static bool     ota_written;   // ...and verified, ready to restart into
static uint32_t ota_start;     // target partition, absolute flash offset
static uint32_t ota_erased;    // bytes erased so far, from ota_start
static ota_update_t ota_update;    // the update being received
static uint8_t      ota_signature[FW_SIGN_SIGNATURE_SIZE];
static uint8_t  ota_page[FLASH_PAGE_SIZE];

// While on trial the bootrom's watchdog restarts into the old image after
// 16.7 s. Reaching the service over Wi-Fi can take longer than that, so the
// trial is stretched (by reloading the watchdog) for up to three minutes: a
// Wi-Fi join can need several tries after a restart (one minute was too
// short for node B on 0.11.5, which rolled back).
enum { OTA_TRIAL_MS = 180 * 1000, OTA_TRIAL_TICK_MS = 4000 };
static btstack_timer_source_t ota_trial_timer;
static uint32_t               ota_trial_left_ms;
static void                   ota_trial_tick(btstack_timer_source_t *timer);

// Outside a trial the watchdog restarts a node whose main loop has stopped
// (a node on Wi-Fi only can't be power-cycled from the window). Fed every
// second from the run loop; the longest wait in normal running is a flash
// sector erase, tens of ms.
enum { OTA_WATCHDOG_MS = 8000, OTA_WATCHDOG_FEED_MS = 1000 };
static btstack_timer_source_t ota_watchdog_timer;
static bool                   ota_watchdog_restarted; // until the service hears
static bool                   ota_watchdog_running;

static void ota_watchdog_feed(btstack_timer_source_t *timer)
{
    watchdog_update();
    btstack_run_loop_set_timer(timer, OTA_WATCHDOG_FEED_MS);
    btstack_run_loop_add_timer(timer);
}

// Once only. Adding the feed timer a second time corrupted BTstack's timer
// list (0.11.5-0.11.14): ota_service_reached() started the watchdog when the
// service's SYNC came in before ota_init() (USB frames were handled from
// interrupt level while main() was still setting up), and ota_init() then
// started it again. btstack_run_loop_base_add_timer() only asserts on a
// timer already in the list (asserts are off in Release builds) and links it
// in again: the list could loop on itself, the run loop then spun for ever,
// and 8 s later the watchdog restarted the node (docs/ota.md, "extra resets").
static void ota_watchdog_start(void)
{
    if (ota_watchdog_running) {
        return;
    }
    ota_watchdog_running = true;
    resets_note(RESET_STATE_WATCHDOG);
    watchdog_enable(OTA_WATCHDOG_MS, true); // paused while a debugger halts us
    btstack_run_loop_set_timer_handler(&ota_watchdog_timer, ota_watchdog_feed);
    btstack_run_loop_set_timer(&ota_watchdog_timer, OTA_WATCHDOG_FEED_MS);
    btstack_run_loop_add_timer(&ota_watchdog_timer);
}


// =============================================================================
// Flash, with both cores and interrupts held off (as BTstack's storage does)
// =============================================================================

typedef struct {
    bool           erase;
    uint32_t       offset;
    const uint8_t *data;
} ota_flash_op_t;

static void ota_flash_op(void *param)
{
    const ota_flash_op_t *op = param;
    if (op->erase) {
        flash_range_erase(op->offset, FLASH_SECTOR_SIZE);
    } else {
        flash_range_program(op->offset, op->data, FLASH_PAGE_SIZE);
    }
}

static bool ota_flash(bool erase, uint32_t offset, const uint8_t *data)
{
    ota_flash_op_t op = {.erase = erase, .offset = offset, .data = data};
    return flash_safe_execute(ota_flash_op, &op, UINT32_MAX) == PICO_OK;
}

// Writes one page at `at` (relative to the partition), erasing sectors first.
static bool ota_write_page(uint32_t at, const uint8_t *page)
{
    while (ota_erased < at + FLASH_PAGE_SIZE) {
        if (!ota_flash(true, ota_start + ota_erased, NULL)) {
            return false;
        }
        ota_erased += FLASH_SECTOR_SIZE;
    }
    return ota_flash(false, ota_start + at, page);
}

// =============================================================================
// Public API
// =============================================================================

// Read on first use: the service's SYNC can arrive (USB runs early) before
// ota_init(), and a trial must still be confirmed then.
static bool ota_is_trial(void)
{
#if !OTA_SUPPORTED
    ota_trial_state = 0; // one image, no trial boots
#endif
#if OTA_SUPPORTED
    if (ota_trial_state < 0) {
        boot_info_t info;
        ota_trial_state = rom_get_boot_info(&info) &&
                          (info.tbyb_and_update_info & BOOT_TBYB_AND_UPDATE_FLAG_BUY_PENDING) != 0;
    }
#endif
    return ota_trial_state == 1;
}
#define ota_trial ota_is_trial()

bool ota_take_watchdog_restart(void)
{
    bool restarted         = ota_watchdog_restarted;
    ota_watchdog_restarted = false;
    return restarted;
}

void ota_init(void)
{
    // Only a restart by our own watchdog_enable(), not an update's restart.
    if (watchdog_enable_caused_reboot()) {
        ota_watchdog_restarted = true;
        printf("[ota] restarted by the watchdog: the node had stopped\n");
    }
    // The bootrom says whether this image still has to confirm itself; the
    // boot type alone isn't reliable (picotool's restart after a load is one
    // too).
    if (ota_trial && ota_confirmed) {
        ota_rules_store_minimum(); // confirmed before the storage was ready
    }
    if (ota_trial && !ota_confirmed) {
        printf("[ota] running a new image on trial; confirming once the service talks to us\n");
        ota_trial_left_ms = OTA_TRIAL_MS;
        btstack_run_loop_set_timer_handler(&ota_trial_timer, ota_trial_tick);
        btstack_run_loop_set_timer(&ota_trial_timer, OTA_TRIAL_TICK_MS);
        btstack_run_loop_add_timer(&ota_trial_timer);
    } else {
        ota_watchdog_start();
    }
}


static void ota_trial_tick(btstack_timer_source_t *timer)
{
    if (!ota_trial || ota_confirmed || ota_trial_left_ms < OTA_TRIAL_TICK_MS) {
        return; // confirmed, or out of time: let the watchdog decide
    }
    ota_trial_left_ms -= OTA_TRIAL_TICK_MS;
    watchdog_hw->load = 0xffffff; // what the bootrom loads: ~16.7 s again
    btstack_run_loop_set_timer(timer, OTA_TRIAL_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

void ota_service_reached(void)
{
    if (!ota_trial || ota_confirmed) {
        return;
    }
#if OTA_SUPPORTED
    ota_confirmed = true;
    // rom_explicit_buy() already holds flash access off itself
    // (flash_safe_execute); wrapping it again leaves interrupts disabled
    // (pico-sdk issue #3298).
    uint32_t    started = to_ms_since_boot(get_absolute_time());
    int         result = rom_explicit_buy(ota_workarea, sizeof ota_workarea);
    printf("[ota] explicit buy took %lu ms\n",
           (unsigned long)(to_ms_since_boot(get_absolute_time()) - started));
    boot_info_t info;
    bool pending = rom_get_boot_info(&info) &&
                   (info.tbyb_and_update_info & BOOT_TBYB_AND_UPDATE_FLAG_BUY_PENDING) != 0;
    printf("[ota] new image %s (%d)\n", pending ? "NOT confirmed" : "confirmed", result);
    if (!pending) {
        resets_note(RESET_STATE_CONFIRMED);
        started = to_ms_since_boot(get_absolute_time());
        ota_rules_store_minimum();
        printf("[ota] storing the minimum took %lu ms\n",
               (unsigned long)(to_ms_since_boot(get_absolute_time()) - started));
        ota_watchdog_start(); // the trial's watchdog is done with
    }
#endif
}

// The partition to write: the A/B partner of the one we run from. (Not
// rom_get_uf2_target_partition: that picks what a drag-and-drop would, which
// is the running partition while it's on trial, and it disturbs the trial's
// bookkeeping.) Fills its absolute flash offset and size.
static bool ota_find_target(uint32_t *start, uint32_t *capacity)
{
#if !OTA_SUPPORTED
    (void)start, (void)capacity;
    return false;
#else
    boot_info_t info;
    if (!rom_get_boot_info(&info) || info.partition < 0) {
        return false; // no partition table
    }
    int running = info.partition;
    int target  = rom_get_b_partition((uint)running);
    if (target < 0) {
        for (int a = 0; a < 16 && target < 0; a++) {
            if (rom_get_b_partition((uint)a) == running) {
                target = a;
            }
        }
    }
    if (target < 0 || target == running) {
        return false;
    }
    uint32_t words[3] = {0};
    int      count    = rom_get_partition_table_info(
        words, 3, PT_INFO_PARTITION_LOCATION_AND_FLAGS | PT_INFO_SINGLE_PARTITION | ((uint32_t)target << 24));
    if (count < 3) {
        return false;
    }
    uint32_t location = words[1];
    // The _BITS constants are masks in place.
    uint32_t first = (location & PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_BITS) >>
                     PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_LSB;
    uint32_t last = (location & PICOBIN_PARTITION_LOCATION_LAST_SECTOR_BITS) >>
                    PICOBIN_PARTITION_LOCATION_LAST_SECTOR_LSB;
    if (last < first) {
        return false;
    }
    *start    = first * FLASH_SECTOR_SIZE;
    *capacity = (last + 1 - first) * FLASH_SECTOR_SIZE;
    return true;
#endif
}

void ota_session_started(void)
{
    ota_active = false;
}

size_t ota_on_begin(const uint8_t *payload, size_t length, uint8_t *reply)
{
    // A request that is refused leaves an update being received as it is.
    ota_update_t   asked;
    uint32_t       start     = 0;
    uint32_t       capacity  = 0;
    uint16_t       chunk     = OTA_CHUNK;
    const uint8_t *signature = NULL;
    uint8_t        status    = ota_rules_read(payload, length, &asked, &signature);
    if (status != OTA_READY_OK) {
        // not one this node understands, or not signed
    } else if (!OTA_SUPPORTED) {
        status = OTA_READY_UNSUPPORTED; // updated by its USB drive only
    } else if (ota_written || (ota_trial && !ota_confirmed)) {
        status = OTA_READY_BUSY; // restarting, or this image isn't confirmed yet
    } else if (!ota_find_target(&start, &capacity)) {
        status = OTA_READY_NO_TABLE;
    } else {
        // Checked up front, so a refused image isn't sent first; the
        // signature again in ota_on_end() over the hash of what was written.
        status = ota_rules_check(&asked, signature, capacity);
    }
    if (status == OTA_READY_UNCHECKED) {
        chunk = 0; // the largest free memory block: not known here
    }
    if (status == OTA_READY_OK) {
        ota_update = asked;
        memcpy(ota_signature, signature, sizeof ota_signature);
        ota_start  = start;
        ota_erased = 0;
        ota_active = true;
        printf("[ota] receiving %u.%u.%u, %lu bytes, into flash at 0x%06lx\n", asked.version[0],
               asked.version[1], asked.version[2], (unsigned long)asked.size, (unsigned long)start);
    }
    return ota_rules_ready(status, chunk, reply);
}

size_t ota_on_data(const uint8_t *payload, size_t length, uint8_t *reply)
{
    uint8_t status = OTA_ACK_OK;
    if (!ota_active) {
        status = OTA_ACK_NOT_STARTED;
    } else if (!ota_rules_data_fits(&ota_update, payload, length)) {
        status = OTA_ACK_OUT_OF_ORDER; // the service resends from `next`
    } else {
        const uint8_t *data = payload + 4;
        size_t         n    = length - 4;
        // Chunks are whole pages except the last; a partial page is padded.
        while (n > 0 && status == OTA_ACK_OK) {
            size_t take = n < FLASH_PAGE_SIZE ? n : FLASH_PAGE_SIZE;
            memset(ota_page, 0xFF, sizeof ota_page);
            memcpy(ota_page, data, take);
            if ((ota_update.next % FLASH_PAGE_SIZE) != 0 ||
                (take < FLASH_PAGE_SIZE && ota_update.next + take != ota_update.size)) {
                status = OTA_ACK_OUT_OF_ORDER; // only the last page may be short
            } else if (!ota_write_page(ota_update.next, ota_page)) {
                status     = OTA_ACK_FLASH_ERROR;
                ota_active = false;
            } else {
                ota_update.next += (uint32_t)take;
                data += take;
                n -= take;
            }
        }
    }
    return ota_rules_ack(&ota_update, status, reply);
}

bool ota_busy(void)
{
    return ota_active || ota_written;
}

uint8_t ota_on_end(void)
{
    if (!ota_active) {
        return OTA_DONE_NOT_STARTED;
    }
    ota_active = false;
    if (ota_update.next != ota_update.size) {
        return OTA_DONE_BAD_SIZE;
    }
    // Read back through the untranslated window: XIP_BASE maps the running
    // partition, not absolute flash.
#if !OTA_SUPPORTED
    return OTA_DONE_NOT_STARTED; // never started: ota_on_begin() refuses
#else
    rom_flash_flush_cache();
    const uint8_t *image = (const uint8_t *)(XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE + ota_start);
    uint8_t        hash[32];
    if (mbedtls_sha256(image, ota_update.size, hash, 0) != 0) {
        return OTA_DONE_FLASH_ERROR;
    }
    if (memcmp(hash, ota_update.hash, sizeof hash) != 0) {
        printf("[ota] image hash doesn't match; not restarting\n");
        return OTA_DONE_BAD_HASH;
    }
    // The signature over the hash of what is in flash, and the version
    // rule, before anything can restart into it.
    if (!ota_rules_version_allowed(&ota_update)) {
        printf("[ota] image too old for this node; not restarting\n");
        return OTA_DONE_BAD_SIGNATURE;
    }
    const uint8_t *key = ota_rules_key(ota_update.slot);
    if (key == NULL) {
        printf("[ota] key slot %u was disabled during the update; not restarting\n",
               ota_update.slot);
        return OTA_DONE_BAD_SIGNATURE;
    }
    fw_sign_result_t checked =
        fw_sign_check(key, ota_update.version, ota_update.size, hash, ota_signature);
    if (checked == FW_SIGN_UNCHECKED) {
        printf("[ota] no memory to check the image's signature; not restarting\n");
        return OTA_DONE_UNCHECKED;
    }
    if (checked != FW_SIGN_GOOD) {
        printf("[ota] image not signed by this node's key; not restarting\n");
        return OTA_DONE_BAD_SIGNATURE;
    }
    // Same chip, other board: its flash size, so its storage, differ.
    char board[FW_IMAGE_MAX_BOARD];
    if (!fw_image_board(image, ota_update.size, XIP_BASE, board, sizeof board) ||
        strcmp(board, BLUETEETH_BOARD_NAME) != 0) {
        printf("[ota] image built for board \"%s\", not %s; not restarting\n", board,
               BLUETEETH_BOARD_NAME);
        return OTA_DONE_WRONG_BOARD;
    }
    ota_written = true;
    printf("[ota] image verified and signed; restarting into it\n");
    return OTA_DONE_OK;
#endif
}

void ota_restart(void)
{
    resets_planned(RESET_PLANNED_UPDATE);
#if OTA_SUPPORTED
#if BLUETEETH_WIFI
    wifi_leave_for_restart();
#endif
    rom_reboot(REBOOT2_FLAG_REBOOT_TYPE_FLASH_UPDATE, 10, XIP_BASE + ota_start, 0);
    for (;;) {
        __wfi();
    }
#else
    watchdog_reboot(0, 0, 10); // not reached: nothing is ever written
    for (;;) {
        tight_loop_contents();
    }
#endif
}

void ota_print_status(void)
{
#if OTA_SUPPORTED
    boot_info_t info;
    if (rom_get_boot_info(&info)) {
        printf("[ota] running from partition %d%s\n", info.partition,
               ota_trial ? (ota_confirmed ? " (new image, confirmed)" : " (new image, on trial)")
                         : "");
    } else {
        printf("[ota] boot info unavailable\n");
    }
#else
    printf("[ota] %s: updates by USB drive (BOOTSEL) only, none over the tunnel\n",
           BLUETEETH_BOARD_NAME);
#endif
    ota_rules_print(ota_active ? &ota_update : NULL);
}
