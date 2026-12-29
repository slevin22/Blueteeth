/*
 * BTstack's flash storage (bonds, Switch 2 controllers, Wi-Fi network, node
 * key), replacing the Pico SDK's pico_flash_bank_instance() through the
 * linker's --wrap.
 *
 * Same layout and logic as the SDK's btstack_flash_bank.c (BSD-3-Clause,
 * Raspberry Pi), with one change: reads go through the untranslated XIP
 * window. Once the flash has a partition table (docs/ota.md), XIP_BASE maps
 * the running partition only, so the SDK's XIP_BASE + offset reads of the
 * storage at the end of flash land outside it and fault. Writes already use
 * absolute offsets.
 */
#include <string.h>

#include "hardware/flash.h"
#include "hardware/sync.h"
#include "hardware/watchdog.h"
#include "hardware/regs/addressmap.h"
#include "pico/btstack_flash_bank.h"
#include "pico/flash.h"
#include "storage.h"
#if BLUETEETH_CONSOLE_USB
#include "btstack_tlv.h"
#include "btstack_tlv_flash_bank.h"
#endif

#define FLASH_BANK_SIZE (PICO_FLASH_BANK_TOTAL_SIZE / 2)

// Uncached too, so a read right after a write sees the new data. The RP2040
// has no partitions or address translation: its plain uncached window is
// already absolute.
#if PICO_RP2040
#define FLASH_BANK_UNTRANSLATED_BASE XIP_NOCACHE_NOALLOC_BASE
#else
#define FLASH_BANK_UNTRANSLATED_BASE XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE
#endif
#define FLASH_BANK_READ_BASE (FLASH_BANK_UNTRANSLATED_BASE + PICO_FLASH_BANK_STORAGE_OFFSET)

typedef struct {
    bool           erase;
    uint32_t       offset;
    const uint8_t *page;
} flash_bank_op_t;

static void flash_bank_mutate(void *param);
static int flash_bank_failures; // flash_safe_execute calls that didn't run
static int flash_bank_last_error;

static void flash_bank_run(flash_bank_op_t *op)
{
    int rc = flash_safe_execute(flash_bank_mutate, op, UINT32_MAX);
    if (rc != PICO_OK) {
        flash_bank_failures++;
        flash_bank_last_error = rc;
    }
}

void flash_bank_report(int *failures, int *last_error)
{
    *failures   = flash_bank_failures;
    *last_error = flash_bank_last_error;
}

static void flash_bank_mutate(void *param)
{
    const flash_bank_op_t *op = param;
    if (op->erase) {
        flash_range_erase(op->offset, FLASH_BANK_SIZE);
    } else {
        flash_range_program(op->offset, op->page, FLASH_PAGE_SIZE);
    }
}

static uint32_t flash_bank_get_size(void *context)
{
    (void)context;
    return FLASH_BANK_SIZE;
}

static uint32_t flash_bank_get_alignment(void *context)
{
    (void)context;
    return 1;
}

static void flash_bank_erase(void *context, int bank)
{
    (void)context;
    flash_bank_op_t op = {
        .erase  = true,
        .offset = PICO_FLASH_BANK_STORAGE_OFFSET + (uint32_t)(FLASH_BANK_SIZE * bank),
    };
    flash_bank_run(&op);
}

static bool flash_bank_in_range(int bank, uint32_t offset, uint32_t size)
{
    return bank >= 0 && bank <= 1 && offset < FLASH_BANK_SIZE && offset + size <= FLASH_BANK_SIZE;
}

static void flash_bank_read(void *context, int bank, uint32_t offset, uint8_t *buffer, uint32_t size)
{
    (void)context;
    if (!flash_bank_in_range(bank, offset, size)) {
        return;
    }
    memcpy(buffer, (const void *)(FLASH_BANK_READ_BASE + (uint32_t)(FLASH_BANK_SIZE * bank) + offset),
           size);
}

static void flash_bank_write(void *context, int bank, uint32_t offset, const uint8_t *data,
                             uint32_t size)
{
    (void)context;
    if (size == 0 || !flash_bank_in_range(bank, offset, size)) {
        return;
    }
    uint32_t bank_start = (uint32_t)(FLASH_BANK_SIZE * bank);
    uint32_t first_page = offset / FLASH_PAGE_SIZE;
    uint32_t last_page  = (offset + size + FLASH_PAGE_SIZE - 1) / FLASH_PAGE_SIZE;
    offset %= FLASH_PAGE_SIZE;
    uint32_t data_pos  = 0;
    uint32_t size_left = size;

    for (uint32_t page = first_page; page < last_page; page++) {
        uint8_t        page_data[FLASH_PAGE_SIZE];
        uint32_t       page_at = bank_start + page * FLASH_PAGE_SIZE;
        const uint8_t *old     = (const uint8_t *)(FLASH_BANK_READ_BASE + page_at);
        // Keep what this write doesn't cover.
        memcpy(page_data, old, FLASH_PAGE_SIZE);
        uint32_t take = size_left < FLASH_PAGE_SIZE - offset ? size_left : FLASH_PAGE_SIZE - offset;
        memcpy(page_data + offset, data + data_pos, take);
        data_pos += take;
        size_left -= take;
        offset = 0;

        flash_bank_op_t op = {
            .erase  = false,
            .offset = PICO_FLASH_BANK_STORAGE_OFFSET + page_at,
            .page   = page_data,
        };
        flash_bank_run(&op);
    }
}

static const hal_flash_bank_t flash_bank = {
    &flash_bank_get_size, &flash_bank_get_alignment, &flash_bank_erase,
    &flash_bank_read,     &flash_bank_write,
};

bool storage_erase_all_and_restart(void)
{
    for (int bank = 0; bank < 2; bank++) {
        flash_bank_erase(NULL, bank);
    }
    // Read back: what matters is what's on the chip.
    const uint8_t *bytes = (const uint8_t *)FLASH_BANK_READ_BASE;
    for (uint32_t i = 0; i < PICO_FLASH_BANK_TOTAL_SIZE; i++) {
        if (bytes[i] != 0xFF) {
            return false;
        }
    }
    save_and_disable_interrupts(); // nothing may write again
    watchdog_reboot(0, 0, 1);
    for (;;) {
        tight_loop_contents();
    }
}

const hal_flash_bank_t *__wrap_pico_flash_bank_instance(void);

const hal_flash_bank_t *__wrap_pico_flash_bank_instance(void)
{
    return &flash_bank;
}

#if BLUETEETH_CONSOLE_USB
// As the SDK's setup_tlv() (btstack_cyw43.c) does later, with its own context.
void storage_open_early(void)
{
    static btstack_tlv_flash_bank_t context;
    btstack_tlv_set_instance(btstack_tlv_flash_bank_init_instance(&context, &flash_bank, NULL),
                             &context);
}
#endif
