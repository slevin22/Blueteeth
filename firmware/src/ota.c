/*
 * Firmware updates over the tunnel (docs/ota.md).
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
#include "btstack_tlv.h"
#include "fw_image.h"
#include "fw_sign.h"
#include "fw_signing_key.h" // generated from firmware/signing/firmware-signing.pub
#if BLUETEETH_WIFI
#include "net_link.h"
#endif
#include "resets.h"

// The lowest version this node takes over the tunnel (anti-rollback,
// docs/ota.md §9): the running version once a new image is confirmed.
#define OTA_MINIMUM_TAG                                                                            \
    (((uint32_t)'R' << 24) | ((uint32_t)'F' << 16) | ((uint32_t)'W' << 8) | 'M')

enum {
    OTA_BEGIN_UNSIGNED_SIZE = 4 + 32 + 3, // before 0.11.13: refused now
    OTA_BEGIN_SIZE          = OTA_BEGIN_UNSIGNED_SIZE + FW_SIGN_SIGNATURE_SIZE,
    // From 0.11.25 a flags byte may follow the signature.
    OTA_BEGIN_FLAGS_SIZE  = OTA_BEGIN_SIZE + 1,
    OTA_BEGIN_SLOT_SIZE     = OTA_BEGIN_FLAGS_SIZE + 1, // then the signing slot (§20.5)
    OTA_BEGIN_FLAG_OLDER  = 0x01, // the owner confirmed going back to an older version
};

static const uint8_t ota_running_version[3] = {BLUETEETH_VERSION_MAJOR, BLUETEETH_VERSION_MINOR,
                                               BLUETEETH_VERSION_PATCH};

#if OTA_SUPPORTED
// Bootrom scratch space for partition lookups and the trial confirmation.
static uint8_t __attribute__((aligned(4))) ota_workarea[4 * 1024];
#endif

static int8_t   ota_trial_state = -1; // this boot is a trial of a new image; -1 not read yet
static bool     ota_confirmed; // ...and it has been confirmed
static bool     ota_active;    // an update is being received
static bool     ota_written;   // ...and verified, ready to restart into
static uint32_t ota_start;     // target partition, absolute flash offset
static uint32_t ota_capacity;  // ...and its size
static uint32_t ota_size;      // image size announced by UPDATE_BEGIN
static uint32_t ota_next;      // next byte wanted
static uint32_t ota_erased;    // bytes erased so far, from ota_start
static uint8_t  ota_hash[32];
static uint8_t  ota_version[3];
static bool     ota_older; // this update may go back (OTA_BEGIN_FLAG_OLDER)

// The signing slot of the update under way (§20.5), and the key it names: the
// slot's signing key, the built-in one while no slot is in use (§20), or NULL.
static uint8_t ota_slot;

static const uint8_t *ota_signing_key(uint8_t slot)
{
#if BLUETEETH_WIFI
    return net_link_signing_key(slot);
#else
    (void)slot;
    return FW_SIGNING_PUBLIC_KEY; // no key slots without Wi-Fi
#endif
}
static uint8_t  ota_signature[FW_SIGN_SIGNATURE_SIZE];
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


static uint32_t ota_read_u32(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static void ota_write_u32(uint8_t *p, uint32_t value)
{
    p[0] = (uint8_t)value;
    p[1] = (uint8_t)(value >> 8);
    p[2] = (uint8_t)(value >> 16);
    p[3] = (uint8_t)(value >> 24);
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
// Anti-rollback minimum, in BTstack's TLV storage
// =============================================================================

static bool ota_read_minimum(uint8_t out[3])
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    return tlv != NULL && tlv->get_tag(context, OTA_MINIMUM_TAG, out, 3) == 3;
}

// A confirmed image raises (or, after a BOOTSEL flash of an older one or an
// update the owner confirmed going back with, lowers) the minimum to its own
// version.
static void ota_store_minimum(void)
{
    uint8_t stored[3];
    if (ota_read_minimum(stored) && fw_version_compare(stored, ota_running_version) == 0) {
        return;
    }
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv == NULL) {
        return; // not ready yet; ota_init() tries again
    }
    uint8_t version[3];
    memcpy(version, ota_running_version, sizeof version);
    tlv->store_tag(context, OTA_MINIMUM_TAG, version, sizeof version);
    printf("[ota] updates older than %u.%u.%u refused from now on\n", version[0], version[1],
           version[2]);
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
        ota_store_minimum(); // confirmed before the storage was ready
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
        ota_store_minimum();
        printf("[ota] storing the minimum took %lu ms\n",
               (unsigned long)(to_ms_since_boot(get_absolute_time()) - started));
        ota_watchdog_start(); // the trial's watchdog is done with
    }
#endif
}

// The partition to write: the A/B partner of the one we run from. (Not
// rom_get_uf2_target_partition: that picks what a drag-and-drop would, which
// is the running partition while it's on trial, and it disturbs the trial's
// bookkeeping.)
static bool ota_find_target(void)
{
#if !OTA_SUPPORTED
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
    ota_start    = first * FLASH_SECTOR_SIZE;
    ota_capacity = (last + 1 - first) * FLASH_SECTOR_SIZE;
    return true;
#endif
}

// Whether `version` may be installed (fw_version_allowed); `older`: going
// back was asked for.
static bool ota_version_allowed(const uint8_t version[3], bool older)
{
    uint8_t minimum[3];
    bool    stored = ota_read_minimum(minimum);
    return fw_version_allowed(version, ota_running_version, stored ? minimum : NULL, older);
}

void ota_session_started(void)
{
    ota_active = false;
}

size_t ota_on_begin(const uint8_t *payload, size_t length, uint8_t *reply)
{
    uint8_t  status = OTA_READY_OK;
    uint16_t chunk  = OTA_CHUNK;
    if (length == OTA_BEGIN_UNSIGNED_SIZE) {
        status = OTA_READY_UNSIGNED; // an older service, or one with no key
        printf("[ota] update refused: not signed\n");
    } else if (length != OTA_BEGIN_SIZE && length != OTA_BEGIN_FLAGS_SIZE &&
               length != OTA_BEGIN_SLOT_SIZE) {
        status = OTA_READY_BAD;
    } else if (!OTA_SUPPORTED) {
        status = OTA_READY_UNSUPPORTED; // updated by its USB drive only
    } else if (ota_written || (ota_trial && !ota_confirmed)) {
        status = OTA_READY_BUSY; // restarting, or this image isn't confirmed yet
    } else {
        if (!ota_find_target()) {
            status = OTA_READY_NO_TABLE;
        } else {
            ota_size = ota_read_u32(payload);
            if (ota_size == 0 || ota_size > ota_capacity) {
                status = OTA_READY_TOO_BIG;
            }
        }
    }
    // Checked up front too, so a refused image isn't sent first; the
    // signature again in ota_on_end() over the hash of what was written.
    bool older = length >= OTA_BEGIN_FLAGS_SIZE &&
                 (payload[OTA_BEGIN_SIZE] & OTA_BEGIN_FLAG_OLDER) != 0;
    if (status == OTA_READY_OK && !ota_version_allowed(payload + 36, older)) {
        status = OTA_READY_TOO_OLD;
        printf("[ota] update to %u.%u.%u refused: older than this node takes%s\n", payload[36],
               payload[37], payload[38], older ? " (never below the downgrade floor)" : "");
    }
    uint8_t        slot = length == OTA_BEGIN_SLOT_SIZE ? payload[OTA_BEGIN_FLAGS_SIZE] : 0;
    const uint8_t *key  = ota_signing_key(slot);
    if (status == OTA_READY_OK && key == NULL) {
        status = OTA_READY_UNSIGNED;
        printf("[ota] update refused: signed by key slot %u, not in use\n", slot);
    }
    if (status == OTA_READY_OK) {
        fw_sign_result_t checked = fw_sign_check(key, payload + 36, ota_size, payload + 4,
                                                 payload + OTA_BEGIN_UNSIGNED_SIZE);
        if (checked == FW_SIGN_UNCHECKED) {
            status = OTA_READY_UNCHECKED;
            chunk  = 0; // the largest free memory block: not known here
            printf("[ota] update refused: no memory to check its signature\n");
        } else if (checked != FW_SIGN_GOOD) {
            status = OTA_READY_UNSIGNED;
            printf("[ota] update refused: not signed by this node's key\n");
        }
    }
    if (status == OTA_READY_OK) {
        memcpy(ota_hash, payload + 4, sizeof ota_hash);
        memcpy(ota_version, payload + 36, sizeof ota_version);
        ota_older = older;
        ota_slot  = slot;
        if (older && fw_version_compare(ota_version, ota_running_version) < 0) {
            printf("[ota] going back to %u.%u.%u, as asked\n", ota_version[0], ota_version[1],
                   ota_version[2]);
        }
        memcpy(ota_signature, payload + OTA_BEGIN_UNSIGNED_SIZE, sizeof ota_signature);
        ota_active = true;
        ota_next   = 0;
        ota_erased = 0;
        printf("[ota] receiving %u.%u.%u, %lu bytes, into flash at 0x%06lx\n", ota_version[0],
               ota_version[1], ota_version[2], (unsigned long)ota_size, (unsigned long)ota_start);
    }
    reply[0] = status;
    reply[1] = (uint8_t)chunk;
    reply[2] = (uint8_t)(chunk >> 8);
    return 3;
}

size_t ota_on_data(const uint8_t *payload, size_t length, uint8_t *reply)
{
    uint8_t status = OTA_ACK_OK;
    if (!ota_active) {
        status = OTA_ACK_NOT_STARTED;
    } else if (length < 4 || ota_read_u32(payload) != ota_next || length - 4 > OTA_CHUNK ||
               ota_next + (length - 4) > ota_size) {
        status = OTA_ACK_OUT_OF_ORDER; // the service resends from ota_next
    } else {
        const uint8_t *data = payload + 4;
        size_t         n    = length - 4;
        // Chunks are whole pages except the last; a partial page is padded.
        while (n > 0 && status == OTA_ACK_OK) {
            size_t take = n < FLASH_PAGE_SIZE ? n : FLASH_PAGE_SIZE;
            memset(ota_page, 0xFF, sizeof ota_page);
            memcpy(ota_page, data, take);
            if ((ota_next % FLASH_PAGE_SIZE) != 0 ||
                (take < FLASH_PAGE_SIZE && ota_next + take != ota_size)) {
                status = OTA_ACK_OUT_OF_ORDER; // only the last page may be short
            } else if (!ota_write_page(ota_next, ota_page)) {
                status     = OTA_ACK_FLASH_ERROR;
                ota_active = false;
            } else {
                ota_next += (uint32_t)take;
                data += take;
                n -= take;
            }
        }
    }
    ota_write_u32(reply, ota_next);
    reply[4] = status;
    return 5;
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
    if (ota_next != ota_size) {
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
    if (mbedtls_sha256(image, ota_size, hash, 0) != 0) {
        return OTA_DONE_FLASH_ERROR;
    }
    if (memcmp(hash, ota_hash, sizeof hash) != 0) {
        printf("[ota] image hash doesn't match; not restarting\n");
        return OTA_DONE_BAD_HASH;
    }
    // The signature over the hash of what is in flash, and the version
    // rule, before anything can restart into it.
    if (!ota_version_allowed(ota_version, ota_older)) {
        printf("[ota] image too old for this node; not restarting\n");
        return OTA_DONE_BAD_SIGNATURE;
    }
    const uint8_t *key = ota_signing_key(ota_slot);
    if (key == NULL) {
        printf("[ota] key slot %u was disabled during the update; not restarting\n", ota_slot);
        return OTA_DONE_BAD_SIGNATURE;
    }
    fw_sign_result_t checked = fw_sign_check(key, ota_version, ota_size, hash, ota_signature);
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
    if (!fw_image_board(image, ota_size, XIP_BASE, board, sizeof board) ||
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
    uint8_t        minimum[3];
    const uint8_t *lowest = ota_running_version;
    if (ota_read_minimum(minimum) && fw_version_compare(minimum, lowest) > 0) {
        lowest = minimum;
    }
    printf("[ota] takes updates signed by key %02x%02x%02x%02x..., %u.%u.%u or later\n",
           FW_SIGNING_PUBLIC_KEY[1], FW_SIGNING_PUBLIC_KEY[2], FW_SIGNING_PUBLIC_KEY[3],
           FW_SIGNING_PUBLIC_KEY[4], lowest[0], lowest[1], lowest[2]);
    if (ota_active) {
        printf("[ota] receiving: %lu of %lu bytes\n", (unsigned long)ota_next,
               (unsigned long)ota_size);
    }
}
