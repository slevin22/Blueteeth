/*
 * Stand-in for the platform's headers: the Pico SDK's and ESP-IDF's calls the update
 * code makes, for test_ota.c. The test provides
 * what is declared here.
 */

#ifndef TEST_STUB_OTA_PLATFORM_H
#define TEST_STUB_OTA_PLATFORM_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Pico SDK
// =============================================================================

enum {
    FLASH_PAGE_SIZE   = 256,
    FLASH_SECTOR_SIZE = 4096,
    PICO_OK           = 0,
};

#define XIP_BASE 0x10000000u

extern uint8_t test_flash[];
#define XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE ((uintptr_t)test_flash)

#define BOOT_TBYB_AND_UPDATE_FLAG_BUY_PENDING        0x01u
#define PT_INFO_PARTITION_LOCATION_AND_FLAGS         0x10u
#define PT_INFO_SINGLE_PARTITION                     0x8000u
#define PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_BITS 0x00001fffu
#define PICOBIN_PARTITION_LOCATION_FIRST_SECTOR_LSB  0u
#define PICOBIN_PARTITION_LOCATION_LAST_SECTOR_BITS  0x03ffe000u
#define PICOBIN_PARTITION_LOCATION_LAST_SECTOR_LSB   13u
#define REBOOT2_FLAG_REBOOT_TYPE_FLASH_UPDATE        4u

typedef unsigned int uint;
typedef uint64_t     absolute_time_t;
typedef struct {
    int8_t  partition;
    uint8_t tbyb_and_update_info;
} boot_info_t;
typedef struct {
    volatile uint32_t load;
} watchdog_hw_t;

extern watchdog_hw_t test_watchdog;
#define watchdog_hw           (&test_watchdog)
#define __wfi()               ((void)0)
#define tight_loop_contents() ((void)0)

absolute_time_t get_absolute_time(void);
uint32_t        to_ms_since_boot(absolute_time_t time);
bool            rom_get_boot_info(boot_info_t *info);
int             rom_get_b_partition(uint partition);
int             rom_get_partition_table_info(uint32_t *out, uint32_t words, uint32_t flags);
int             rom_explicit_buy(uint8_t *buffer, uint32_t size);
void            rom_flash_flush_cache(void);
int             rom_reboot(uint32_t flags, uint32_t delay_ms, uint32_t p0, uint32_t p1);
int             flash_safe_execute(void (*run)(void *), void *param, uint32_t timeout_ms);
void            flash_range_erase(uint32_t offset, size_t count);
void            flash_range_program(uint32_t offset, const uint8_t *data, size_t count);
void            watchdog_update(void);
void            watchdog_enable(uint32_t ms, bool pause);
void            watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t ms);
bool            watchdog_enable_caused_reboot(void);

// =============================================================================
// ESP-IDF
// =============================================================================

typedef int      esp_err_t;
typedef uint32_t esp_ota_handle_t;
typedef enum { ESP_RST_POWERON, ESP_RST_TASK_WDT, ESP_RST_INT_WDT, ESP_RST_WDT } esp_reset_reason_t;
typedef enum { ESP_OTA_IMG_UNDEFINED, ESP_OTA_IMG_PENDING_VERIFY } esp_ota_img_states_t;
typedef struct {
    uint32_t    size;
    const char *label;
} esp_partition_t;
typedef struct {
    char project_name[32];
} esp_app_desc_t;

enum {
    ESP_OK                      = 0,
    ESP_ERR_OTA_VALIDATE_FAILED = 0x1503,
    OTA_WITH_SEQUENTIAL_WRITES  = 1,
    MALLOC_CAP_8BIT             = 4,
};

const char            *esp_err_to_name(esp_err_t err);
esp_reset_reason_t     esp_reset_reason(void);
void                   esp_restart(void);
esp_err_t              esp_task_wdt_add(void *task);
esp_err_t              esp_task_wdt_reset(void);
size_t                 heap_caps_get_largest_free_block(uint32_t caps);
const esp_partition_t *esp_ota_get_running_partition(void);
const esp_partition_t *esp_ota_get_next_update_partition(const esp_partition_t *from);
esp_err_t              esp_ota_get_state_partition(const esp_partition_t *partition,
                                                   esp_ota_img_states_t  *state);
esp_err_t              esp_ota_mark_app_valid_cancel_rollback(void);
esp_err_t              esp_ota_mark_app_invalid_rollback_and_reboot(void);
esp_err_t esp_ota_begin(const esp_partition_t *partition, size_t size, esp_ota_handle_t *handle);
esp_err_t esp_ota_write(esp_ota_handle_t handle, const void *data, size_t size);
esp_err_t esp_ota_end(esp_ota_handle_t handle);
esp_err_t esp_ota_abort(esp_ota_handle_t handle);
esp_err_t esp_ota_set_boot_partition(const esp_partition_t *partition);
esp_err_t esp_ota_get_partition_description(const esp_partition_t *partition, esp_app_desc_t *out);
esp_err_t esp_partition_read(const esp_partition_t *partition, size_t at, void *out, size_t size);

#endif
