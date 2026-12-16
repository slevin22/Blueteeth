/*
 * The service's discovery beacon (protocol/tunnel.md §18): its layout, the
 * checks that need no key, the tag comparison and the replay rule. Pure C
 * with no SDK, so the host tests build it; the HMAC itself is the caller's
 * (net_link.c, with mbedtls), since only it holds the node key.
 */

#ifndef BEACON_H
#define BEACON_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    BEACON_PORT        = 47131, // UDP
    BEACON_VERSION     = 1,
    BEACON_NONCE_SIZE  = 8,
    BEACON_TAG_SIZE    = 16,
    BEACON_SERIAL_SIZE = 16,
    BEACON_BODY_SIZE   = 23, // everything before the tag
    BEACON_SIZE        = BEACON_BODY_SIZE + BEACON_TAG_SIZE,
    // What the tag is made over: the node's serial, then the body.
    BEACON_MAC_INPUT_SIZE = BEACON_SERIAL_SIZE + BEACON_BODY_SIZE,
};

// The label K_disc is made with: K_disc = HMAC-SHA256(node key, label).
// Kept byte-for-byte from the project's old name (docs/rename.md): it is
// protocol, not branding, and nodes and saved keys depend on it.
#define BEACON_KEY_LABEL "roamba discovery"

// =============================================================================
// Types
// =============================================================================

// A beacon's fields, once its layout has been checked (not yet its tag).
typedef struct {
    uint8_t  address[4]; // a.b.c.d
    uint16_t port;
    uint32_t timestamp;
    uint8_t  nonce[BEACON_NONCE_SIZE];
    uint8_t  tag[BEACON_TAG_SIZE];
} beacon_t;

// The last beacon accepted, for the replay rule.
typedef struct {
    bool     any;
    uint32_t timestamp;
    uint8_t  nonce[BEACON_NONCE_SIZE];
} beacon_replay_t;

// =============================================================================
// Public API
// =============================================================================

// Checks the size, magic, version, port and address (rule 1 of §18) and
// reads the fields. False for anything a service never sends.
bool beacon_parse(const uint8_t *data, size_t length, beacon_t *out);

// The bytes the tag is made over: serial[16] then the first 23 bytes of the
// beacon (`data` must be at least BEACON_BODY_SIZE long).
void beacon_mac_input(const char serial[BEACON_SERIAL_SIZE], const uint8_t *data,
                      uint8_t out[BEACON_MAC_INPUT_SIZE]);

// Compares the received tag with the first 16 bytes of the HMAC the node
// worked out, in constant time.
bool beacon_tag_matches(const beacon_t *beacon, const uint8_t mac[BEACON_TAG_SIZE]);

// Whether the beacon is fresh against the last one accepted: a timestamp at
// least as new and, at the same timestamp, another nonce.
bool beacon_fresh(const beacon_replay_t *last, const beacon_t *beacon);

// Whether the beacon's timestamp is at most `ahead_s` seconds past the last
// one accepted (true if none was). A beacon made with a stolen key and dated
// far ahead would otherwise make every genuine one stale (§18 rule 3).
bool beacon_not_too_far_ahead(const beacon_replay_t *last, const beacon_t *beacon,
                              uint32_t ahead_s);

// Records an accepted beacon as the last one.
void beacon_accept(beacon_replay_t *last, const beacon_t *beacon);

#endif // BEACON_H
