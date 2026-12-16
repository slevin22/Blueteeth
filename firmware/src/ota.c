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
#include "mbedtls/sha256.h"
#include "pico/bootrom.h"
#include "pico/flash.h"

// Bootrom scratch space for partition lookups and the trial confirmation.
static uint8_t __attribute__((aligned(4))) ota_workarea[4 * 1024];

static bool     ota_trial;     // this boot is a trial of a new image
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
static uint8_t  ota_page[FLASH_PAGE_SIZE];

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
// Public API
// =============================================================================

void ota_init(void)
{
    // The bootrom says whether this image still has to confirm itself; the
    // boot type alone isn't reliable (picotool's restart after a load is one
    // too).
    boot_info_t info;
    ota_trial = rom_get_boot_info(&info) &&
                (info.tbyb_and_update_info & BOOT_TBYB_AND_UPDATE_FLAG_BUY_PENDING) != 0;
    if (ota_trial) {
        printf("[ota] running a new image on trial; confirming once the service talks to us\n");
    }
}

// Confirming rewrites the image's flag in flash, so it runs with both cores
// and interrupts kept off flash, like any other flash write.
static void ota_buy(void *param)
{
    *(int *)param = rom_explicit_buy(ota_workarea, sizeof ota_workarea);
}

void ota_service_reached(void)
{
    if (!ota_trial || ota_confirmed) {
        return;
    }
    ota_confirmed = true;
    int result    = -1;
    int safe      = flash_safe_execute(ota_buy, &result, UINT32_MAX);
    printf("[ota] new image confirmed (%d, %d)\n", safe, result);
}

size_t ota_on_begin(const uint8_t *payload, size_t length, uint8_t *reply)
{
    uint8_t status = OTA_READY_OK;
    if (length != 4 + 32 + 3) {
        status = OTA_READY_BAD;
    } else if (ota_written) {
        status = OTA_READY_BUSY; // restarting into the last one
    } else {
        resident_partition_t partition;
        rom_flash_flush_cache();
        int found = rom_get_uf2_target_partition(ota_workarea, sizeof ota_workarea,
                                                 RP2350_ARM_S_FAMILY_ID, &partition);
        uint32_t location = partition.permissions_and_location;
        // The _BITS constants are masks in place.
        uint32_t first = (location & PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_BITS) >>
                         PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_LSB;
        uint32_t last = (location & PICOBIN_PARTITION_LOCATION_LAST_SECTOR_BITS) >>
                        PICOBIN_PARTITION_LOCATION_LAST_SECTOR_LSB;
        if (found < 0 || last < first) {
            status = OTA_READY_NO_TABLE;
        } else {
            ota_start    = first * FLASH_SECTOR_SIZE;
            ota_capacity = (last + 1 - first) * FLASH_SECTOR_SIZE;
            ota_size     = ota_read_u32(payload);
            if (ota_size == 0 || ota_size > ota_capacity) {
                status = OTA_READY_TOO_BIG;
            }
        }
    }
    if (status == OTA_READY_OK) {
        memcpy(ota_hash, payload + 4, sizeof ota_hash);
        memcpy(ota_version, payload + 36, sizeof ota_version);
        ota_active = true;
        ota_next   = 0;
        ota_erased = 0;
        printf("[ota] receiving %u.%u.%u, %lu bytes, into flash at 0x%06lx\n", ota_version[0],
               ota_version[1], ota_version[2], (unsigned long)ota_size, (unsigned long)ota_start);
    }
    reply[0] = status;
    reply[1] = (uint8_t)OTA_CHUNK;
    reply[2] = (uint8_t)(OTA_CHUNK >> 8);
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
    ota_written = true;
    printf("[ota] image verified; restarting into it\n");
    return OTA_DONE_OK;
}

void ota_restart(void)
{
    rom_reboot(REBOOT2_FLAG_REBOOT_TYPE_FLASH_UPDATE, 10, XIP_BASE + ota_start, 0);
    for (;;) {
        __wfi();
    }
}

void ota_print_status(void)
{
    boot_info_t info;
    if (rom_get_boot_info(&info)) {
        printf("[ota] running from partition %d%s\n", info.partition,
               ota_trial ? (ota_confirmed ? " (new image, confirmed)" : " (new image, on trial)")
                         : "");
    } else {
        printf("[ota] boot info unavailable\n");
    }
    if (ota_active) {
        printf("[ota] receiving: %lu of %lu bytes\n", (unsigned long)ota_next,
               (unsigned long)ota_size);
    }
}
