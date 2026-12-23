/*
 * What a firmware update must be to be taken, for every board (docs/ota.md,
 * protocol/tunnel.md §9 and §20.5): the request's layout, the version rule,
 * the key slot and the signature, and the order of the data. Writing the
 * image, checking what was written and restarting into it are the platform's:
 * ota.c on the Pico, esp32/main/ota_esp32.c on the ESP32.
 */

#ifndef BLUETEETH_OTA_RULES_H
#define BLUETEETH_OTA_RULES_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "fw_sign.h"

// =============================================================================
// Types
// =============================================================================

// An update asked for, and how far it has come.
typedef struct {
    uint32_t size; // the image's, in bytes
    uint32_t next; // the next byte wanted
    uint8_t  hash[32];
    uint8_t  version[3];
    bool     older; // the owner confirmed going back to an older version
    uint8_t  slot;  // whose signing key made the signature
} ota_update_t;

// =============================================================================
// Public API
// =============================================================================

// Reads UPDATE_BEGIN's payload; `signature` is set to where it is in it.
// OTA_READY_OK, OTA_READY_UNSIGNED for the form from before signatures, or
// OTA_READY_BAD for any other length.
uint8_t ota_rules_read(const uint8_t *payload, size_t length, ota_update_t *update,
                       const uint8_t **signature);

// Whether the update may be received into `capacity` bytes: its size, its
// version, its slot and its signature, in that order (OTA_READY_*).
uint8_t ota_rules_check(const ota_update_t *update, const uint8_t signature[FW_SIGN_SIGNATURE_SIZE],
                        uint32_t capacity);

// Writes UPDATE_READY into `reply`; returns its length.
size_t ota_rules_ready(uint8_t status, uint16_t chunk, uint8_t *reply);

// Whether UPDATE_DATA's payload is the next piece of the update.
bool ota_rules_data_fits(const ota_update_t *update, const uint8_t *payload, size_t length);

// Writes UPDATE_ACK into `reply`; returns its length.
size_t ota_rules_ack(const ota_update_t *update, uint8_t status, uint8_t *reply);

// Whether the version may still be installed, asked again before it is.
bool ota_rules_version_allowed(const ota_update_t *update);

// The signing key of `slot`, the built-in one while no slot is in use (§20),
// or NULL if the slot isn't in use.
const uint8_t *ota_rules_key(uint8_t slot);

// A confirmed image raises (or, after a flash of an older one or an update
// the owner confirmed going back with, lowers) the lowest version taken to
// its own. Nothing if the storage isn't ready yet.
void ota_rules_store_minimum(void);

// Console: what updates are taken, and one being received (NULL: none).
void ota_rules_print(const ota_update_t *update);

#endif
