/*
 * The update rules shared by every board. See ota_rules.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "ota_rules.h"

#include <stdio.h>
#include <string.h>

#include "fw_signing_key.h" // generated from firmware/signing/firmware-signing.pub
#include "ota.h"
#include "storage.h"
#if BLUETEETH_WIFI
#include "net_link.h"
#endif

// =============================================================================
// Constants
// =============================================================================

// The lowest version this node takes over the tunnel (anti-rollback,
// docs/ota.md §9): the running version once a new image is confirmed.
#define OTA_RULES_MINIMUM_TAG                                                                      \
    (((uint32_t)'R' << 24) | ((uint32_t)'F' << 16) | ((uint32_t)'W' << 8) | 'M')

// UPDATE_BEGIN (protocol/tunnel.md §9.1): size u32, hash, version; then the
// signature, a flags byte and the slot, each only in the longer forms.
enum {
    OTA_RULES_AT_HASH       = 4,
    OTA_RULES_AT_VERSION    = OTA_RULES_AT_HASH + 32,
    OTA_RULES_AT_SIGNATURE  = OTA_RULES_AT_VERSION + 3,
    OTA_RULES_AT_FLAGS      = OTA_RULES_AT_SIGNATURE + FW_SIGN_SIGNATURE_SIZE,
    OTA_RULES_AT_SLOT       = OTA_RULES_AT_FLAGS + 1,
    OTA_RULES_UNSIGNED_SIZE = OTA_RULES_AT_SIGNATURE, // before 0.11.13: refused now
    OTA_RULES_SIGNED_SIZE   = OTA_RULES_AT_FLAGS,
    OTA_RULES_FLAGS_SIZE    = OTA_RULES_AT_SLOT,
    OTA_RULES_SLOT_SIZE     = OTA_RULES_AT_SLOT + 1,
    OTA_RULES_FLAG_OLDER    = 0x01, // the owner confirmed going back to an older version
};

static const uint8_t OTA_RULES_RUNNING[3] = {BLUETEETH_VERSION_MAJOR, BLUETEETH_VERSION_MINOR,
                                             BLUETEETH_VERSION_PATCH};

// =============================================================================
// Helpers
// =============================================================================

static uint32_t ota_rules_get_u32(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static bool ota_rules_read_minimum(uint8_t out[3])
{
    return storage_get(OTA_RULES_MINIMUM_TAG, out, 3) == 3;
}

// =============================================================================
// Public API
// =============================================================================

uint8_t ota_rules_read(const uint8_t *payload, size_t length, ota_update_t *update,
                       const uint8_t **signature)
{
    if (length == OTA_RULES_UNSIGNED_SIZE) {
        printf("[ota] update refused: not signed\n"); // an older service, or one with no key
        return OTA_READY_UNSIGNED;
    }
    if (length != OTA_RULES_SIGNED_SIZE && length != OTA_RULES_FLAGS_SIZE &&
        length != OTA_RULES_SLOT_SIZE) {
        return OTA_READY_BAD;
    }
    update->size = ota_rules_get_u32(payload);
    update->next = 0;
    memcpy(update->hash, payload + OTA_RULES_AT_HASH, sizeof update->hash);
    memcpy(update->version, payload + OTA_RULES_AT_VERSION, sizeof update->version);
    *signature = payload + OTA_RULES_AT_SIGNATURE;
    update->older =
        length >= OTA_RULES_FLAGS_SIZE && (payload[OTA_RULES_AT_FLAGS] & OTA_RULES_FLAG_OLDER) != 0;
    update->slot = length == OTA_RULES_SLOT_SIZE ? payload[OTA_RULES_AT_SLOT] : 0;
    return OTA_READY_OK;
}

uint8_t ota_rules_check(const ota_update_t *update, const uint8_t signature[FW_SIGN_SIGNATURE_SIZE],
                        uint32_t capacity)
{
    const uint8_t *version = update->version;
    if (update->size == 0 || update->size > capacity) {
        return OTA_READY_TOO_BIG;
    }
    if (!ota_rules_version_allowed(update)) {
        printf("[ota] update to %u.%u.%u refused: older than this node takes%s\n", version[0],
               version[1], version[2], update->older ? " (never below the downgrade floor)" : "");
        return OTA_READY_TOO_OLD;
    }
    const uint8_t *key = ota_rules_key(update->slot);
    if (key == NULL) {
        printf("[ota] update refused: signed by key slot %u, not in use\n", update->slot);
        return OTA_READY_UNSIGNED;
    }
    switch (fw_sign_check(key, version, update->size, update->hash, signature)) {
    case FW_SIGN_GOOD:
        break;
    case FW_SIGN_UNCHECKED:
        printf("[ota] update refused: no memory to check its signature\n");
        return OTA_READY_UNCHECKED;
    default:
        printf("[ota] update refused: not signed by this node's key\n");
        return OTA_READY_UNSIGNED;
    }
    if (update->older && fw_version_compare(version, OTA_RULES_RUNNING) < 0) {
        printf("[ota] going back to %u.%u.%u, as asked\n", version[0], version[1], version[2]);
    }
    return OTA_READY_OK;
}

size_t ota_rules_ready(uint8_t status, uint16_t chunk, uint8_t *reply)
{
    reply[0] = status;
    reply[1] = (uint8_t)chunk;
    reply[2] = (uint8_t)(chunk >> 8);
    return 3;
}

bool ota_rules_data_fits(const ota_update_t *update, const uint8_t *payload, size_t length)
{
    return length >= 4 && ota_rules_get_u32(payload) == update->next && length - 4 <= OTA_CHUNK &&
           length - 4 <= update->size - update->next;
}

size_t ota_rules_ack(const ota_update_t *update, uint8_t status, uint8_t *reply)
{
    reply[0] = (uint8_t)update->next;
    reply[1] = (uint8_t)(update->next >> 8);
    reply[2] = (uint8_t)(update->next >> 16);
    reply[3] = (uint8_t)(update->next >> 24);
    reply[4] = status;
    return 5;
}

bool ota_rules_version_allowed(const ota_update_t *update)
{
    uint8_t minimum[3];
    bool    stored = ota_rules_read_minimum(minimum);
    return fw_version_allowed(update->version, OTA_RULES_RUNNING, stored ? minimum : NULL,
                              update->older);
}

const uint8_t *ota_rules_key(uint8_t slot)
{
#if BLUETEETH_WIFI
    return net_link_signing_key(slot);
#else
    (void)slot;
    return FW_SIGNING_PUBLIC_KEY; // no key slots without Wi-Fi
#endif
}

void ota_rules_store_minimum(void)
{
    uint8_t stored[3];
    if (ota_rules_read_minimum(stored) && fw_version_compare(stored, OTA_RULES_RUNNING) == 0) {
        return;
    }
    if (!storage_ready()) {
        return; // ota_init() tries again
    }
    storage_set(OTA_RULES_MINIMUM_TAG, OTA_RULES_RUNNING, sizeof OTA_RULES_RUNNING);
    printf("[ota] updates older than %u.%u.%u refused from now on\n", OTA_RULES_RUNNING[0],
           OTA_RULES_RUNNING[1], OTA_RULES_RUNNING[2]);
}

void ota_rules_print(const ota_update_t *update)
{
    uint8_t        minimum[3];
    const uint8_t *lowest = OTA_RULES_RUNNING;
    if (ota_rules_read_minimum(minimum) && fw_version_compare(minimum, lowest) > 0) {
        lowest = minimum;
    }
    printf("[ota] takes updates signed by key %02x%02x%02x%02x..., %u.%u.%u or later\n",
           FW_SIGNING_PUBLIC_KEY[1], FW_SIGNING_PUBLIC_KEY[2], FW_SIGNING_PUBLIC_KEY[3],
           FW_SIGNING_PUBLIC_KEY[4], lowest[0], lowest[1], lowest[2]);
    if (update != NULL) {
        printf("[ota] receiving: %lu of %lu bytes\n", (unsigned long)update->next,
               (unsigned long)update->size);
    }
}
