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
    BEACON_AT_PORT      = 5,
    BEACON_AT_ADDRESS   = 7,
    BEACON_AT_TIMESTAMP = 11,
    BEACON_AT_NONCE     = 15,
    BEACON_AT_TAG       = 23,
};

// =============================================================================
// Public API
// =============================================================================

bool beacon_parse(const uint8_t *data, size_t length, beacon_t *out)
{
    if (data == NULL || length != BEACON_SIZE || memcmp(data, BEACON_MAGIC, 4) != 0 ||
        data[BEACON_AT_VERSION] != BEACON_VERSION) {
        return false;
    }
    uint16_t       port    = (uint16_t)(data[BEACON_AT_PORT] | (data[BEACON_AT_PORT + 1] << 8));
    const uint8_t *address = &data[BEACON_AT_ADDRESS];
    // 0.x.x.x, loopback, and multicast, reserved and broadcast (224 and up):
    // no service can be reached there.
    if (port == 0 || address[0] == 0 || address[0] == 127 || address[0] >= 224) {
        return false;
    }
    memcpy(out->address, address, 4);
    out->port      = port;
    out->timestamp = (uint32_t)data[BEACON_AT_TIMESTAMP] |
                     ((uint32_t)data[BEACON_AT_TIMESTAMP + 1] << 8) |
                     ((uint32_t)data[BEACON_AT_TIMESTAMP + 2] << 16) |
                     ((uint32_t)data[BEACON_AT_TIMESTAMP + 3] << 24);
    memcpy(out->nonce, &data[BEACON_AT_NONCE], BEACON_NONCE_SIZE);
    memcpy(out->tag, &data[BEACON_AT_TAG], BEACON_TAG_SIZE);
    return true;
}

void beacon_mac_input(const char serial[BEACON_SERIAL_SIZE], const uint8_t *data,
                      uint8_t out[BEACON_MAC_INPUT_SIZE])
{
    memcpy(out, serial, BEACON_SERIAL_SIZE);
    memcpy(&out[BEACON_SERIAL_SIZE], data, BEACON_BODY_SIZE);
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

bool beacon_not_too_far_ahead(const beacon_replay_t *last, const beacon_t *beacon,
                              uint32_t ahead_s)
{
    if (!last->any || beacon->timestamp <= last->timestamp) {
        return true;
    }
    return beacon->timestamp - last->timestamp <= ahead_s;
}

void beacon_accept(beacon_replay_t *last, const beacon_t *beacon)
{
    last->any       = true;
    last->timestamp = beacon->timestamp;
    memcpy(last->nonce, beacon->nonce, BEACON_NONCE_SIZE);
}
