/*
 * The service's discovery beacon. See beacon.h and protocol/tunnel.md §18.
 */

// =============================================================================
// Includes
// =============================================================================

#include "beacon.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

// The beacon's magic, kept byte-for-byte from the project's old name
// (docs/rename.md): it is protocol, not branding, and nodes depend on it.
static const uint8_t BEACON_MAGIC[4] = {'R', 'M', 'B', 'B'};

enum {
    BEACON_AT_VERSION   = 4,
    BEACON_AT_PORT      = 5, // version 2: each field one byte further on (the slot is at 5)
    BEACON_AT_ADDRESS   = 7,
    BEACON_AT_TIMESTAMP = 11,
    BEACON_AT_NONCE     = 15,
    BEACON_AT_TAG       = 23,
    BEACON_SLOTS        = 8,
};

// =============================================================================
// Public API
// =============================================================================

bool beacon_parse(const uint8_t *data, size_t length, beacon_t *out)
{
    if (data == NULL || length < BEACON_SIZE || memcmp(data, BEACON_MAGIC, 4) != 0) {
        return false;
    }
    uint8_t version = data[BEACON_AT_VERSION];
    size_t  at      = 0; // version 2's fields are one byte further on
    uint8_t slot    = 0;
    if (version == BEACON_VERSION && length == BEACON_SIZE) {
        at = 0;
    } else if (version == BEACON_VERSION_2 && length == BEACON_SIZE_2) {
        slot = data[BEACON_AT_PORT];
        if (slot >= BEACON_SLOTS) {
            return false;
        }
        at = 1;
    } else {
        return false;
    }
    uint16_t       port    = (uint16_t)(data[BEACON_AT_PORT + at] | (data[BEACON_AT_PORT + at + 1] << 8));
    const uint8_t *address = &data[BEACON_AT_ADDRESS + at];
    // 0.x.x.x, loopback, and multicast, reserved and broadcast (224 and up):
    // no service can be reached there.
    if (port == 0 || address[0] == 0 || address[0] == 127 || address[0] >= 224) {
        return false;
    }
    const uint8_t *stamp = &data[BEACON_AT_TIMESTAMP + at];
    out->version   = version;
    out->slot      = slot;
    memcpy(out->address, address, 4);
    out->port      = port;
    out->timestamp = (uint32_t)stamp[0] | ((uint32_t)stamp[1] << 8) | ((uint32_t)stamp[2] << 16) |
                     ((uint32_t)stamp[3] << 24);
    memcpy(out->nonce, &data[BEACON_AT_NONCE + at], BEACON_NONCE_SIZE);
    memcpy(out->tag, &data[BEACON_AT_TAG + at], BEACON_TAG_SIZE);
    return true;
}

size_t beacon_mac_input(const char serial[BEACON_SERIAL_SIZE], const uint8_t *data,
                        uint8_t version, uint8_t out[BEACON_MAC_INPUT_SIZE_2])
{
    size_t body = version == BEACON_VERSION_2 ? BEACON_BODY_SIZE_2 : BEACON_BODY_SIZE;
    memcpy(out, serial, BEACON_SERIAL_SIZE);
    memcpy(&out[BEACON_SERIAL_SIZE], data, body);
    return BEACON_SERIAL_SIZE + body;
}

bool beacon_tag_matches(const beacon_t *beacon, const uint8_t mac[BEACON_TAG_SIZE])
{
    volatile uint8_t difference = 0;
    for (size_t i = 0; i < BEACON_TAG_SIZE; i++) {
        difference |= (uint8_t)(beacon->tag[i] ^ mac[i]);
    }
    return difference == 0;
}

bool beacon_fresh(const beacon_replay_t *last, const beacon_t *beacon)
{
    if (!last->any) {
        return true;
    }
    if (beacon->timestamp != last->timestamp) {
        return beacon->timestamp > last->timestamp;
    }
    return memcmp(beacon->nonce, last->nonce, BEACON_NONCE_SIZE) != 0;
}

void beacon_accept(beacon_replay_t *last, const beacon_t *beacon)
{
    last->any       = true;
    last->timestamp = beacon->timestamp;
    memcpy(last->nonce, beacon->nonce, BEACON_NONCE_SIZE);
}
