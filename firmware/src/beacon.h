/*
 * The service's discovery beacon (protocol/tunnel.md §18, and version 2 with a
 * key slot, §20.3): its layout, the
 * checks that need no key, the tag comparison and the replay rule. Pure C
 * with no SDK, so the host tests build it; the HMAC itself is the caller's
 * (net_link.c, with net_kx_hmac), since only it holds the node key.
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
    BEACON_VERSION_2   = 2, // with a key slot (firmware 0.12.0)
    BEACON_NONCE_SIZE  = 8,
    BEACON_TAG_SIZE    = 16,
    BEACON_SERIAL_SIZE = 16,
    BEACON_BODY_SIZE   = 23, // everything before the tag (version 1)
    BEACON_SIZE        = BEACON_BODY_SIZE + BEACON_TAG_SIZE,
    BEACON_BODY_SIZE_2 = 24, // version 2: one byte more, the slot
    BEACON_SIZE_2      = BEACON_BODY_SIZE_2 + BEACON_TAG_SIZE,
    BEACON_MAX_SIZE    = BEACON_SIZE_2,
    BEACON_SERVERS     = 8, // whose last beacon is remembered
    // A server not remembered may be dated this far before the newest beacon
    // accepted, as servers' clocks differ, s.
    BEACON_CLOCKS_APART = 3600,
    // What the tag is made over: the node's serial, then the body.
    BEACON_MAC_INPUT_SIZE   = BEACON_SERIAL_SIZE + BEACON_BODY_SIZE,
    BEACON_MAC_INPUT_SIZE_2 = BEACON_SERIAL_SIZE + BEACON_BODY_SIZE_2,
};

// The label K_disc is made with: K_disc = HMAC-SHA256(node key, label).
// Kept byte-for-byte from the project's old name (docs/rename.md): it is
// protocol, not branding, and nodes and saved keys depend on it.
#define BEACON_KEY_LABEL "roamba discovery"
// Version 2's label: K_disc = HMAC-SHA256(the slot's link key, label).
#define BEACON_KEY_LABEL_2 "blueteeth discovery"

// =============================================================================
// Types
// =============================================================================

// A beacon's fields, once its layout has been checked (not yet its tag).
typedef struct {
    uint8_t  version;    // 1, or 2 with a slot
    uint8_t  slot;       // version 2: the key slot it's tagged with; 0 for version 1
    uint8_t  address[4]; // a.b.c.d
    uint16_t port;
    uint32_t timestamp;
    uint8_t  nonce[BEACON_NONCE_SIZE];
    uint8_t  tag[BEACON_TAG_SIZE];
} beacon_t;

// The last beacon accepted from one server, told by its slot and address:
// servers can share a slot.
typedef struct {
    bool     any;
    uint8_t  slot;
    uint8_t  address[4];
    uint32_t timestamp;
    uint8_t  nonce[BEACON_NONCE_SIZE];
} beacon_last_t;

// The beacons accepted, for the replay rule.
typedef struct {
    beacon_last_t servers[BEACON_SERVERS];
    bool          any;
    uint32_t      newest; // the latest timestamp of any server
} beacon_replay_t;

// =============================================================================
// Public API
// =============================================================================

// Checks the size, magic, version, port and address (rule 1 of §18) and
// reads the fields: version 1 (39 bytes) or 2 (40 bytes, a slot 0-7). False
// for anything a service never sends.
bool beacon_parse(const uint8_t *data, size_t length, beacon_t *out);

// The bytes the tag is made over: serial[16] then the body of the beacon
// (23 bytes for version 1, 24 for version 2, as `version` says; `data` must
// be that long). Returns how many bytes it wrote to `out`.
size_t beacon_mac_input(const char serial[BEACON_SERIAL_SIZE], const uint8_t *data,
                        uint8_t version, uint8_t out[BEACON_MAC_INPUT_SIZE_2]);

// Compares the received tag with the first 16 bytes of the HMAC the node
// worked out, in constant time.
bool beacon_tag_matches(const beacon_t *beacon, const uint8_t mac[BEACON_TAG_SIZE]);

// Whether the beacon is fresh against the last one accepted from its server:
// a timestamp at least as new and, at the same timestamp, another nonce. From
// a server not remembered: at most BEACON_CLOCKS_APART before the newest.
bool beacon_fresh(const beacon_replay_t *last, const beacon_t *beacon);

// Records an accepted beacon as its server's last one, in place of the server
// dated furthest back if too many are remembered.
void beacon_accept(beacon_replay_t *last, const beacon_t *beacon);

#endif // BEACON_H
