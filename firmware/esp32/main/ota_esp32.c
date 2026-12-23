/*
 * Firmware updates over the tunnel on the ESP32 (ota.h, docs/ota.md): the
 * Pico's rules, on ESP-IDF's two app slots (partitions.csv).
 *
 * The new image goes into the slot the node isn't running from, erased as
 * it's written. At the end its SHA-256 is read back from flash and checked,
 * with the signature by the PC's key (fw_sign.h) and the version floor, and
 * the app description must name this board. Then the node restarts into it
 * on trial: the bootloader (CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE) runs it
 * once as "pending verify"; it confirms itself once the service talks to it.
 * If it restarts before that, or 3 minutes pass, the old image comes back.
 *
 * The watchdog is ESP-IDF's task watchdog on the BTstack task, fed from the
 * run loop every second: a run loop stuck for 8 s restarts the node.
 */

#include "ota.h"

#include <stdio.h>
#include <string.h>

#include "btstack_run_loop.h"
#include "esp_app_desc.h"
#include "esp_heap_caps.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"
#include "esp_system.h"
#include "esp_task_wdt.h"
#include "fw_sign.h"
#include "mbedtls/sha256.h"
#include "ota_rules.h"
#include "resets.h"

// The app description's project name (../CMakeLists.txt): names the board.
// The name before the rename (docs/rename.md): nodes take only an update
// with the project name they run.
#define OTA_PROJECT_NAME "roambt_" BLUETEETH_BOARD_NAME

enum {
    OTA_TRIAL_MS            = 180 * 1000,
    OTA_WATCHDOG_FEED_MS    = 1000,
    OTA_READ_CHUNK          = 1024,
};

static bool                   ota_trial;     // this boot is a new image on trial
static bool                   ota_confirmed; // ...and it has been confirmed
static bool                   ota_active;
static bool                   ota_written;
static const esp_partition_t *ota_target;
static esp_ota_handle_t       ota_handle;
static ota_update_t           ota_update;                       // the update being received
static uint8_t                ota_key[FW_SIGN_PUBLIC_KEY_SIZE]; // the key it was checked with

static btstack_timer_source_t ota_trial_timer;
static btstack_timer_source_t ota_watchdog_timer;
static bool                   ota_watchdog_running;
static bool                   ota_watchdog_restarted;

// =============================================================================
// Helpers
// =============================================================================

static void ota_watchdog_feed(btstack_timer_source_t *timer)
{
    esp_task_wdt_reset();
    btstack_run_loop_set_timer(timer, OTA_WATCHDOG_FEED_MS);
    btstack_run_loop_add_timer(timer);
}

static void ota_watchdog_start(void)
{
    if (ota_watchdog_running) {
        return;
    }
    ota_watchdog_running = true;
    resets_note(RESET_STATE_WATCHDOG);
    esp_task_wdt_add(NULL); // this task: the BTstack run loop
    btstack_run_loop_set_timer_handler(&ota_watchdog_timer, ota_watchdog_feed);
    btstack_run_loop_set_timer(&ota_watchdog_timer, OTA_WATCHDOG_FEED_MS);
    btstack_run_loop_add_timer(&ota_watchdog_timer);
}

// Out of time on trial: back to the old image.
static void ota_trial_expired(btstack_timer_source_t *timer)
{
    (void)timer;
    if (ota_confirmed) {
        return;
    }
    printf("[ota] the service never talked to the new image; going back to the old one\n");
    fflush(stdout);
    esp_ota_mark_app_invalid_rollback_and_reboot();
}

// SHA-256 of the received image, read back from flash.
static bool ota_hash_written(uint8_t out[32])
{
    static uint8_t           chunk[OTA_READ_CHUNK];
    mbedtls_sha256_context   sha;
    bool                     ok = true;
    mbedtls_sha256_init(&sha);
    ok = mbedtls_sha256_starts(&sha, 0) == 0;
    for (uint32_t at = 0; ok && at < ota_update.size; at += OTA_READ_CHUNK) {
        uint32_t left = ota_update.size - at;
        uint32_t take = left < OTA_READ_CHUNK ? left : OTA_READ_CHUNK;
        ok            = esp_partition_read(ota_target, at, chunk, take) == ESP_OK &&
             mbedtls_sha256_update(&sha, chunk, take) == 0;
    }
    ok = ok && mbedtls_sha256_finish(&sha, out) == 0;
    mbedtls_sha256_free(&sha);
    return ok;
}

// =============================================================================
// Public API (ota.h)
// =============================================================================

bool ota_take_watchdog_restart(void)
{
    bool restarted         = ota_watchdog_restarted;
    ota_watchdog_restarted = false;
    return restarted;
}

void ota_init(void)
{
    esp_reset_reason_t reason = esp_reset_reason();
    if (reason == ESP_RST_TASK_WDT || reason == ESP_RST_INT_WDT || reason == ESP_RST_WDT) {
        ota_watchdog_restarted = true;
        printf("[ota] restarted by the watchdog: the node had stopped\n");
    }
    esp_ota_img_states_t state = ESP_OTA_IMG_UNDEFINED;
    ota_trial = esp_ota_get_state_partition(esp_ota_get_running_partition(), &state) == ESP_OK &&
                state == ESP_OTA_IMG_PENDING_VERIFY;
    if (ota_trial) {
        printf("[ota] running a new image on trial; confirming once the service talks to us\n");
        resets_note(RESET_STATE_TRIAL);
        btstack_run_loop_set_timer_handler(&ota_trial_timer, ota_trial_expired);
        btstack_run_loop_set_timer(&ota_trial_timer, OTA_TRIAL_MS);
        btstack_run_loop_add_timer(&ota_trial_timer);
    }
    ota_watchdog_start(); // a hang on trial also restarts, into the old image
}

void ota_service_reached(void)
{
    if (!ota_trial || ota_confirmed) {
        return;
    }
    esp_err_t err = esp_ota_mark_app_valid_cancel_rollback();
    printf("[ota] new image %s (%s)\n", err == ESP_OK ? "confirmed" : "NOT confirmed",
           esp_err_to_name(err));
    if (err == ESP_OK) {
        ota_confirmed = true;
        btstack_run_loop_remove_timer(&ota_trial_timer);
        resets_note(RESET_STATE_CONFIRMED);
        ota_rules_store_minimum();
    }
}

// Gives up an update being received. Nothing is selected to boot until one is
// complete, so the running image stays.
static void ota_drop(void)
{
    if (ota_active) {
        printf("[ota] unfinished update dropped at %lu bytes\n", (unsigned long)ota_update.next);
        esp_ota_abort(ota_handle);
        ota_active = false;
    }
}

void ota_session_started(void)
{
    ota_drop();
}

size_t ota_on_begin(const uint8_t *payload, size_t length, uint8_t *reply)
{
    // A request that is refused leaves an update being received as it is.
    ota_update_t           asked;
    const esp_partition_t *target    = NULL;
    const uint8_t         *signature = NULL;
    uint16_t               chunk     = OTA_CHUNK;
    uint8_t                status    = ota_rules_read(payload, length, &asked, &signature);
    if (status != OTA_READY_OK) {
        // not one this node understands, or not signed
    } else if (ota_written || (ota_trial && !ota_confirmed)) {
        status = OTA_READY_BUSY; // restarting, or this image isn't confirmed yet
    } else if ((target = esp_ota_get_next_update_partition(NULL)) == NULL) {
        status = OTA_READY_NO_TABLE;
    } else {
        status = ota_rules_check(&asked, signature, target->size);
    }
    if (status == OTA_READY_UNCHECKED) {
        // Seen with Wi-Fi and Bluetooth both on. The service asks again, and
        // logs how little was left.
        size_t largest = heap_caps_get_largest_free_block(MALLOC_CAP_8BIT);
        chunk          = largest > UINT16_MAX ? UINT16_MAX : (uint16_t)largest;
    }
    if (status == OTA_READY_OK) {
        ota_drop(); // one whose link went away: a new BEGIN starts over
        // Erased as it's written: a whole slot at once would hold the run
        // loop for seconds.
        esp_err_t err = esp_ota_begin(target, OTA_WITH_SEQUENTIAL_WRITES, &ota_handle);
        if (err != ESP_OK) {
            printf("[ota] can't start writing (%s)\n", esp_err_to_name(err));
            status = OTA_READY_NO_TABLE;
        }
    }
    if (status == OTA_READY_OK) {
        ota_update = asked;
        ota_target = target;
        ota_active = true;
        memcpy(ota_key, ota_rules_key(asked.slot), sizeof ota_key);
        printf("[ota] receiving %u.%u.%u, %lu bytes, into slot %s\n", asked.version[0],
               asked.version[1], asked.version[2], (unsigned long)asked.size, target->label);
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
        esp_err_t err = esp_ota_write(ota_handle, payload + 4, length - 4);
        if (err != ESP_OK) {
            printf("[ota] write failed at %lu (%s)\n", (unsigned long)ota_update.next,
                   esp_err_to_name(err));
            esp_ota_abort(ota_handle);
            status     = OTA_ACK_FLASH_ERROR;
            ota_active = false;
        } else {
            ota_update.next += (uint32_t)(length - 4);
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
        esp_ota_abort(ota_handle);
        return OTA_DONE_BAD_SIZE;
    }
    // ESP-IDF's own check of the image (its format and its appended hash).
    esp_err_t err = esp_ota_end(ota_handle);
    if (err != ESP_OK) {
        printf("[ota] not a valid ESP32 image (%s); not restarting\n", esp_err_to_name(err));
        return err == ESP_ERR_OTA_VALIDATE_FAILED ? OTA_DONE_BAD_HASH : OTA_DONE_FLASH_ERROR;
    }
    uint8_t hash[32];
    if (!ota_hash_written(hash)) {
        return OTA_DONE_FLASH_ERROR;
    }
    if (memcmp(hash, ota_update.hash, sizeof hash) != 0) {
        printf("[ota] image hash doesn't match; not restarting\n");
        return OTA_DONE_BAD_HASH;
    }
    // The signature was checked in ota_on_begin(), over this version, size and
    // hash, and the image has just matched that hash: it is the signed one.
    // Not checked again: with Wi-Fi and Bluetooth on, the check ran out of
    // memory here and good updates were refused. What may have changed since
    // is the slot: its key must still be the one that check used.
    const uint8_t *key = ota_rules_key(ota_update.slot);
    if (key == NULL || memcmp(key, ota_key, sizeof ota_key) != 0) {
        printf("[ota] key slot %u was changed or disabled during the update; not restarting\n",
               ota_update.slot);
        return OTA_DONE_BAD_SIGNATURE;
    }
    if (!ota_rules_version_allowed(&ota_update)) {
        printf("[ota] image too old for this node; not restarting\n");
        return OTA_DONE_BAD_SIGNATURE;
    }
    esp_app_desc_t description;
    if (esp_ota_get_partition_description(ota_target, &description) != ESP_OK ||
        strncmp(description.project_name, OTA_PROJECT_NAME, sizeof description.project_name) != 0) {
        printf("[ota] image built for \"%.32s\", not %s; not restarting\n",
               description.project_name, OTA_PROJECT_NAME);
        return OTA_DONE_WRONG_BOARD;
    }
    ota_written = true;
    printf("[ota] image verified and signed; restarting into it\n");
    return OTA_DONE_OK;
}

void ota_restart(void)
{
    resets_planned(RESET_PLANNED_UPDATE);
    if (ota_written && esp_ota_set_boot_partition(ota_target) != ESP_OK) {
        printf("[ota] can't select the new image; restarting into this one\n");
    }
    fflush(stdout);
    esp_restart();
}

void ota_print_status(void)
{
    const esp_partition_t *running = esp_ota_get_running_partition();
    printf("[ota] running from slot %s%s\n", running != NULL ? running->label : "?",
           ota_trial ? (ota_confirmed ? " (new image, confirmed)" : " (new image, on trial)") : "");
    ota_rules_print(ota_active ? &ota_update : NULL);
}
