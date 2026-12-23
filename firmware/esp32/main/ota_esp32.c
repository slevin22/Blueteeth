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
#include "btstack_tlv.h"
#include "esp_app_desc.h"
#include "esp_heap_caps.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"
#include "esp_system.h"
#include "esp_task_wdt.h"
#include "fw_sign.h"
#include "fw_signing_key.h" // generated from firmware/signing/firmware-signing.pub
#if BLUETEETH_WIFI
#include "net_link.h"
#endif
#include "mbedtls/sha256.h"
#include "resets.h"

#define OTA_MINIMUM_TAG                                                                            \
    (((uint32_t)'R' << 24) | ((uint32_t)'F' << 16) | ((uint32_t)'W' << 8) | 'M')

// The app description's project name (../CMakeLists.txt): names the board.
// The name before the rename (docs/rename.md): nodes take only an update
// with the project name they run.
#define OTA_PROJECT_NAME "roambt_" BLUETEETH_BOARD_NAME

enum {
    OTA_BEGIN_UNSIGNED_SIZE = 4 + 32 + 3,
    OTA_BEGIN_SIZE          = OTA_BEGIN_UNSIGNED_SIZE + FW_SIGN_SIGNATURE_SIZE,
    OTA_BEGIN_FLAGS_SIZE    = OTA_BEGIN_SIZE + 1,
    OTA_BEGIN_SLOT_SIZE     = OTA_BEGIN_FLAGS_SIZE + 1, // then the signing slot (§20.5)
    OTA_BEGIN_FLAG_OLDER    = 0x01,
    OTA_TRIAL_MS            = 180 * 1000,
    OTA_WATCHDOG_FEED_MS    = 1000,
    OTA_READ_CHUNK          = 1024,
};

static const uint8_t ota_running_version[3] = {BLUETEETH_VERSION_MAJOR, BLUETEETH_VERSION_MINOR,
                                               BLUETEETH_VERSION_PATCH};

static bool                   ota_trial;     // this boot is a new image on trial
static bool                   ota_confirmed; // ...and it has been confirmed
static bool                   ota_active;
static bool                   ota_written;
static const esp_partition_t *ota_target;
static esp_ota_handle_t       ota_handle;
static uint32_t               ota_size;
static uint32_t               ota_next;
static uint8_t                ota_hash[32];
static uint8_t                ota_version[3];
static bool                   ota_older;

// The signing slot of the update under way (§20.5), and the key it names: the
// slot's signing key, the built-in one while no slot is in use (§20), or NULL.
static uint8_t ota_slot;
static uint8_t ota_key[FW_SIGN_PUBLIC_KEY_SIZE]; // the key its signature was checked with

static const uint8_t *ota_signing_key(uint8_t slot)
{
#if BLUETEETH_WIFI
    return net_link_signing_key(slot);
#else
    (void)slot;
    return FW_SIGNING_PUBLIC_KEY; // no key slots without Wi-Fi
#endif
}

static btstack_timer_source_t ota_trial_timer;
static btstack_timer_source_t ota_watchdog_timer;
static bool                   ota_watchdog_running;
static bool                   ota_watchdog_restarted;

// =============================================================================
// Helpers
// =============================================================================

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

static bool ota_read_minimum(uint8_t out[3])
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    return tlv != NULL && tlv->get_tag(context, OTA_MINIMUM_TAG, out, 3) == 3;
}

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
        return;
    }
    uint8_t version[3];
    memcpy(version, ota_running_version, sizeof version);
    tlv->store_tag(context, OTA_MINIMUM_TAG, version, sizeof version);
    printf("[ota] updates older than %u.%u.%u refused from now on\n", version[0], version[1],
           version[2]);
}

static bool ota_version_allowed(const uint8_t version[3], bool older)
{
    uint8_t minimum[3];
    bool    stored = ota_read_minimum(minimum);
    return fw_version_allowed(version, ota_running_version, stored ? minimum : NULL, older);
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
    for (uint32_t at = 0; ok && at < ota_size; at += OTA_READ_CHUNK) {
        uint32_t take = ota_size - at < OTA_READ_CHUNK ? ota_size - at : OTA_READ_CHUNK;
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
        ota_store_minimum();
    }
}

// Gives up an update being received. Nothing is selected to boot until one is
// complete, so the running image stays.
static void ota_drop(void)
{
    if (ota_active) {
        printf("[ota] unfinished update dropped at %lu bytes\n", (unsigned long)ota_next);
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
    uint8_t  status = OTA_READY_OK;
    uint16_t chunk  = OTA_CHUNK;
    if (length == OTA_BEGIN_UNSIGNED_SIZE) {
        status = OTA_READY_UNSIGNED;
        printf("[ota] update refused: not signed\n");
    } else if (length != OTA_BEGIN_SIZE && length != OTA_BEGIN_FLAGS_SIZE &&
               length != OTA_BEGIN_SLOT_SIZE) {
        status = OTA_READY_BAD;
    } else if (ota_written || (ota_trial && !ota_confirmed)) {
        status = OTA_READY_BUSY;
    } else {
        ota_drop(); // one whose link went away: a new BEGIN starts over
        ota_target = esp_ota_get_next_update_partition(NULL);
        if (ota_target == NULL) {
            status = OTA_READY_NO_TABLE;
        } else {
            ota_size = ota_read_u32(payload);
            if (ota_size == 0 || ota_size > ota_target->size) {
                status = OTA_READY_TOO_BIG;
            }
        }
    }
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
            // Seen with Wi-Fi and Bluetooth both on. The service asks again,
            // and logs how little was left.
            size_t largest = heap_caps_get_largest_free_block(MALLOC_CAP_8BIT);
            status         = OTA_READY_UNCHECKED;
            chunk          = largest > UINT16_MAX ? UINT16_MAX : (uint16_t)largest;
            printf("[ota] update refused: no memory to check its signature (largest block %u)\n",
                   (unsigned)largest);
        } else if (checked != FW_SIGN_GOOD) {
            status = OTA_READY_UNSIGNED;
            printf("[ota] update refused: not signed by this node's key\n");
        }
    }
    if (status == OTA_READY_OK) {
        // Erased as it's written: a whole slot at once would hold the run
        // loop for seconds.
        esp_err_t err = esp_ota_begin(ota_target, OTA_WITH_SEQUENTIAL_WRITES, &ota_handle);
        if (err != ESP_OK) {
            printf("[ota] can't start writing (%s)\n", esp_err_to_name(err));
            status = OTA_READY_NO_TABLE;
        }
    }
    if (status == OTA_READY_OK) {
        memcpy(ota_hash, payload + 4, sizeof ota_hash);
        memcpy(ota_version, payload + 36, sizeof ota_version);
        ota_older  = older;
        ota_slot   = slot;
        memcpy(ota_key, key, sizeof ota_key);
        ota_active = true;
        ota_next   = 0;
        if (older && fw_version_compare(ota_version, ota_running_version) < 0) {
            printf("[ota] going back to %u.%u.%u, as asked\n", ota_version[0], ota_version[1],
                   ota_version[2]);
        }
        printf("[ota] receiving %u.%u.%u, %lu bytes, into slot %s\n", ota_version[0],
               ota_version[1], ota_version[2], (unsigned long)ota_size, ota_target->label);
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
        status = OTA_ACK_OUT_OF_ORDER;
    } else {
        esp_err_t err = esp_ota_write(ota_handle, payload + 4, length - 4);
        if (err != ESP_OK) {
            printf("[ota] write failed at %lu (%s)\n", (unsigned long)ota_next,
                   esp_err_to_name(err));
            esp_ota_abort(ota_handle);
            status     = OTA_ACK_FLASH_ERROR;
            ota_active = false;
        } else {
            ota_next += (uint32_t)(length - 4);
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
    if (memcmp(hash, ota_hash, sizeof hash) != 0) {
        printf("[ota] image hash doesn't match; not restarting\n");
        return OTA_DONE_BAD_HASH;
    }
    // The signature was checked in ota_on_begin(), over this version, size and
    // hash, and the image has just matched that hash: it is the signed one.
    // Not checked again: with Wi-Fi and Bluetooth on, the check ran out of
    // memory here and good updates were refused. What may have changed since
    // is the slot: its key must still be the one that check used.
    const uint8_t *key = ota_signing_key(ota_slot);
    if (key == NULL || memcmp(key, ota_key, sizeof ota_key) != 0) {
        printf("[ota] key slot %u was changed or disabled during the update; not restarting\n",
               ota_slot);
        return OTA_DONE_BAD_SIGNATURE;
    }
    if (!ota_version_allowed(ota_version, ota_older)) {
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
