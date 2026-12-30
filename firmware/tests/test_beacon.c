/*
 * Unit tests for beacon (protocol/tunnel.md §18), against the shared vectors
 * in protocol/discovery-vectors.txt (path in BEACON_VECTORS_PATH, set by
 * CMake) and, for version 2 beacons, protocol/slot-vectors.txt (SLOT_VECTORS_PATH). The service's Rust beacon code is tested against the same file.
 *
 * The firmware makes its HMACs with mbedtls, which isn't built on the host:
 * this test has its own small SHA-256 (FIPS 180-4) and HMAC (RFC 2104),
 * checked first against the standard's known answers, to make the tags the
 * firmware would.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "beacon.h"
#include "test_harness.h"

// =============================================================================
// Helpers: SHA-256 and HMAC-SHA256
// =============================================================================

typedef struct {
    uint32_t state[8];
    uint8_t  block[64];
    size_t   used;
    uint64_t total;
} sha256_t;

static const uint32_t SHA256_K[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
};

static uint32_t rotr(uint32_t x, int n)
{
    return (x >> n) | (x << (32 - n));
}

static void sha256_block(sha256_t *h)
{
    uint32_t w[64];
    for (int i = 0; i < 16; i++) {
        w[i] = ((uint32_t)h->block[4 * i] << 24) | ((uint32_t)h->block[4 * i + 1] << 16) |
               ((uint32_t)h->block[4 * i + 2] << 8) | h->block[4 * i + 3];
    }
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i]        = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t v[8];
    memcpy(v, h->state, sizeof v);
    for (int i = 0; i < 64; i++) {
        uint32_t s1 = rotr(v[4], 6) ^ rotr(v[4], 11) ^ rotr(v[4], 25);
        uint32_t ch = (v[4] & v[5]) ^ (~v[4] & v[6]);
        uint32_t t1 = v[7] + s1 + ch + SHA256_K[i] + w[i];
        uint32_t s0 = rotr(v[0], 2) ^ rotr(v[0], 13) ^ rotr(v[0], 22);
        uint32_t mj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
        memmove(&v[1], &v[0], 7 * sizeof v[0]);
        v[4] += t1;
        v[0] = t1 + s0 + mj;
    }
    for (int i = 0; i < 8; i++) {
        h->state[i] += v[i];
    }
}

static void sha256_start(sha256_t *h)
{
    static const uint32_t initial[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                                        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    memcpy(h->state, initial, sizeof initial);
    h->used  = 0;
    h->total = 0;
}

static void sha256_add(sha256_t *h, const uint8_t *data, size_t length)
{
    for (size_t i = 0; i < length; i++) {
        h->block[h->used++] = data[i];
        if (h->used == 64) {
            sha256_block(h);
            h->used = 0;
        }
    }
    h->total += length;
}

static void sha256_finish(sha256_t *h, uint8_t out[32])
{
    uint64_t bits = h->total * 8;
    uint8_t  one  = 0x80;
    uint8_t  zero = 0;
    sha256_add(h, &one, 1);
    while (h->used != 56) {
        sha256_add(h, &zero, 1);
    }
    uint8_t length[8];
    for (int i = 0; i < 8; i++) {
        length[i] = (uint8_t)(bits >> (56 - 8 * i));
    }
    sha256_add(h, length, 8);
    for (int i = 0; i < 8; i++) {
        out[4 * i]     = (uint8_t)(h->state[i] >> 24);
        out[4 * i + 1] = (uint8_t)(h->state[i] >> 16);
        out[4 * i + 2] = (uint8_t)(h->state[i] >> 8);
        out[4 * i + 3] = (uint8_t)h->state[i];
    }
}

// HMAC-SHA256 with a key of at most 64 bytes (all this test needs).
static void hmac_sha256(const uint8_t *key, size_t key_length, const uint8_t *data, size_t length,
                        uint8_t out[32])
{
    uint8_t  pad[64];
    uint8_t  inner[32];
    sha256_t h;

    memset(pad, 0x36, sizeof pad);
    for (size_t i = 0; i < key_length; i++) {
        pad[i] ^= key[i];
    }
    sha256_start(&h);
    sha256_add(&h, pad, sizeof pad);
    sha256_add(&h, data, length);
    sha256_finish(&h, inner);

    memset(pad, 0x5c, sizeof pad);
    for (size_t i = 0; i < key_length; i++) {
        pad[i] ^= key[i];
    }
    sha256_start(&h);
    sha256_add(&h, pad, sizeof pad);
    sha256_add(&h, inner, sizeof inner);
    sha256_finish(&h, out);
}

// =============================================================================
// Helpers: vectors
// =============================================================================

static size_t from_hex(const char *hex, uint8_t *out, size_t out_size)
{
    size_t length = strlen(hex) / 2;
    if (length > out_size) {
        printf("  vector too long\n");
        exit(1);
    }
    for (size_t i = 0; i < length; i++) {
        unsigned value = 0;
        if (sscanf(&hex[2 * i], "%2x", &value) != 1) {
            printf("  bad hex\n");
            exit(1);
        }
        out[i] = (uint8_t)value;
    }
    return length;
}

// What a node with this key and serial makes of a datagram: true, with the
// fields, if it would accept it (rules 1 and 2; freshness is tested apart).
static bool node_accepts(const char *serial, const uint8_t key[32], const uint8_t *data,
                         size_t length, beacon_t *beacon)
{
    if (!beacon_parse(data, length, beacon)) {
        return false;
    }
    uint8_t beacon_key[32];
    uint8_t input[BEACON_MAC_INPUT_SIZE_2];
    uint8_t mac[32];
    const char *label = beacon->version == BEACON_VERSION_2 ? BEACON_KEY_LABEL_2 : BEACON_KEY_LABEL;
    hmac_sha256(key, 32, (const uint8_t *)label, strlen(label), beacon_key);
    size_t input_length = beacon_mac_input(serial, data, beacon->version, input);
    hmac_sha256(beacon_key, sizeof beacon_key, input, input_length, mac);
    return beacon_tag_matches(beacon, mac);
}

// =============================================================================
// Tests
// =============================================================================

static void test_sha256_known_answers(void)
{
    // FIPS 180-4 example "abc", and RFC 4231 test case 2.
    uint8_t  out[32];
    uint8_t  expected[32];
    sha256_t h;
    sha256_start(&h);
    sha256_add(&h, (const uint8_t *)"abc", 3);
    sha256_finish(&h, out);
    from_hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", expected, 32);
    CHECK(memcmp(out, expected, 32) == 0);

    const char *data = "what do ya want for nothing?";
    hmac_sha256((const uint8_t *)"Jefe", 4, (const uint8_t *)data, strlen(data), out);
    from_hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", expected, 32);
    CHECK(memcmp(out, expected, 32) == 0);
}

static void test_vectors(void)
{
    FILE *file = fopen(BEACON_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("  can't open %s\n", BEACON_VECTORS_PATH);
        CHECK(false);
        return;
    }
    char line[1024];
    int  kdiscs = 0, beacons = 0, rejects = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        char     kind[16], name[64], serial[64], key_hex[80], address[32], nonce_hex[32], hex[256];
        unsigned port           = 0;
        unsigned long timestamp = 0;
        uint8_t       key[32], data[128], nonce[8];
        if (line[0] == '#' || sscanf(line, "%15s", kind) != 1) {
            continue;
        }
        if (strcmp(kind, "kdisc") == 0) {
            uint8_t expected[32], beacon_key[32];
            CHECK(sscanf(line, "%*s %79s %255s", key_hex, hex) == 2);
            from_hex(key_hex, key, sizeof key);
            from_hex(hex, expected, sizeof expected);
            hmac_sha256(key, 32, (const uint8_t *)BEACON_KEY_LABEL, strlen(BEACON_KEY_LABEL),
                        beacon_key);
            CHECK(memcmp(beacon_key, expected, 32) == 0);
            kdiscs++;
        } else if (strcmp(kind, "beacon") == 0) {
            CHECK(sscanf(line, "%*s %63s %63s %79s %31s %u %lu %31s %255s", name, serial, key_hex,
                         address, &port, &timestamp, nonce_hex, hex) == 8);
            printf("  beacon %s\n", name);
            from_hex(key_hex, key, sizeof key);
            from_hex(nonce_hex, nonce, sizeof nonce);
            size_t   length = from_hex(hex, data, sizeof data);
            unsigned a, b, c, d;
            CHECK(sscanf(address, "%u.%u.%u.%u", &a, &b, &c, &d) == 4);
            beacon_t beacon;
            CHECK(strlen(serial) == BEACON_SERIAL_SIZE);
            CHECK(node_accepts(serial, key, data, length, &beacon));
            CHECK(beacon.address[0] == a && beacon.address[1] == b && beacon.address[2] == c &&
                  beacon.address[3] == d);
            CHECK(beacon.port == port);
            CHECK(beacon.timestamp == (uint32_t)timestamp);
            CHECK(memcmp(beacon.nonce, nonce, sizeof nonce) == 0);
            beacons++;
        } else if (strcmp(kind, "reject") == 0) {
            CHECK(sscanf(line, "%*s %63s %63s %79s %255s", name, serial, key_hex, hex) == 4);
            printf("  reject %s\n", name);
            from_hex(key_hex, key, sizeof key);
            size_t   length = from_hex(hex, data, sizeof data);
            beacon_t beacon;
            CHECK(!node_accepts(serial, key, data, length, &beacon));
            rejects++;
        }
    }
    fclose(file);
    CHECK(kdiscs == 2);
    CHECK(beacons == 3);
    CHECK(rejects >= 10);
}

// protocol/slot-vectors.txt: version 2 beacons (§20.3) accepted with these fields, and
// datagrams a node holding the key in that slot must refuse.
static void test_slot_vectors(void)
{
    FILE *file = fopen(SLOT_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("  can't open %s\n", SLOT_VECTORS_PATH);
        CHECK(false);
        return;
    }
    char line[1024];
    int  beacons = 0, rejects = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        char          kind[16], serial[64], key_hex[80], address[32], nonce_hex[32], hex[256];
        unsigned      slot = 0, port = 0;
        unsigned long timestamp = 0;
        uint8_t       key[32], data[128], nonce[8];
        beacon_t      beacon;
        if (line[0] == '#' || sscanf(line, "%15s", kind) != 1) {
            continue;
        }
        if (strcmp(kind, "beacon2") == 0) {
            CHECK(sscanf(line, "%*s %63s %79s %u %31s %u %lu %31s %255s", serial, key_hex, &slot,
                         address, &port, &timestamp, nonce_hex, hex) == 8);
            from_hex(key_hex, key, sizeof key);
            from_hex(nonce_hex, nonce, sizeof nonce);
            size_t   length = from_hex(hex, data, sizeof data);
            unsigned a, b, c, d;
            CHECK(sscanf(address, "%u.%u.%u.%u", &a, &b, &c, &d) == 4);
            CHECK(length == BEACON_SIZE_2);
            CHECK(node_accepts(serial, key, data, length, &beacon));
            CHECK(beacon.version == BEACON_VERSION_2);
            CHECK(beacon.slot == slot);
            CHECK(beacon.address[0] == a && beacon.address[1] == b && beacon.address[2] == c &&
                  beacon.address[3] == d);
            CHECK(beacon.port == port);
            CHECK(beacon.timestamp == (uint32_t)timestamp);
            CHECK(memcmp(beacon.nonce, nonce, sizeof nonce) == 0);
            beacons++;
        } else if (strcmp(kind, "reject2") == 0) {
            CHECK(sscanf(line, "%*s %63s %79s %u %255s", serial, key_hex, &slot, hex) == 4);
            from_hex(key_hex, key, sizeof key);
            size_t length = from_hex(hex, data, sizeof data);
            // The node checks only the slot it holds the key in, so a beacon naming another
            // slot is refused too, whatever its tag.
            bool accepted = node_accepts(serial, key, data, length, &beacon) &&
                            beacon.version == BEACON_VERSION_2 && beacon.slot == slot;
            CHECK(!accepted);
            rejects++;
        }
    }
    fclose(file);
    CHECK(beacons == 2);
    CHECK(rejects == 5);
}

static void test_replay(void)
{
    beacon_replay_t last;
    memset(&last, 0, sizeof last);
    beacon_t first       = {.timestamp = 1000, .nonce = {1}};
    beacon_t same        = first;
    beacon_t other_nonce = {.timestamp = 1000, .nonce = {2}};
    beacon_t older       = {.timestamp = 999, .nonce = {3}};
    beacon_t newer       = {.timestamp = 1002, .nonce = {1}};

    CHECK(beacon_fresh(&last, &older)); // nothing accepted yet: anything goes
    CHECK(beacon_fresh(&last, &first));
    beacon_accept(&last, &first);
    CHECK(!beacon_fresh(&last, &same)); // replayed
    CHECK(!beacon_fresh(&last, &older));
    CHECK(beacon_fresh(&last, &other_nonce)); // another interface, same second
    CHECK(beacon_fresh(&last, &newer));
    beacon_accept(&last, &newer);
    CHECK(!beacon_fresh(&last, &first));
    CHECK(!beacon_fresh(&last, &other_nonce));
}

// An old beacon replayed to a node that has accepted none since it started
// must not keep the genuine ones out, however much newer they are.
static void test_old_replay_gives_way(void)
{
    beacon_replay_t last;
    memset(&last, 0, sizeof last);
    beacon_t old = {.timestamp = 1000, .nonce = {1}};
    CHECK(beacon_fresh(&last, &old));
    beacon_accept(&last, &old);
    beacon_t genuine = {.timestamp = 1000 + 90 * 86400, .nonce = {2}};
    CHECK(beacon_fresh(&last, &genuine));
    beacon_accept(&last, &genuine);
    CHECK(!beacon_fresh(&last, &old));
}

// Servers whose clocks differ don't keep each other's beacons out: each is
// held against its own last one.
static void test_clocks_apart(void)
{
    beacon_replay_t last;
    memset(&last, 0, sizeof last);
    beacon_t ahead  = {.address = {192, 168, 1, 2}, .timestamp = 100032, .nonce = {1}};
    beacon_t behind = {.address = {192, 168, 1, 3}, .timestamp = 100000, .nonce = {2}};
    beacon_accept(&last, &ahead);
    CHECK(beacon_fresh(&last, &behind));
    beacon_accept(&last, &behind);
    CHECK(!beacon_fresh(&last, &behind)); // replayed
    CHECK(!beacon_fresh(&last, &ahead));
    behind.timestamp++;
    CHECK(beacon_fresh(&last, &behind));

    // Another slot is another server, though the address is the same.
    beacon_t slot = behind;
    slot.slot     = 1;
    slot.timestamp -= 10;
    CHECK(beacon_fresh(&last, &slot));

    // Out of the blue and far behind the newest: an old one replayed.
    beacon_t old = {.address = {192, 168, 1, 4}, .timestamp = 100032 - BEACON_CLOCKS_APART};
    CHECK(beacon_fresh(&last, &old));
    old.timestamp--;
    CHECK(!beacon_fresh(&last, &old));

    // More servers than are remembered: the one furthest back makes room.
    for (uint8_t i = 0; i < BEACON_SERVERS; i++) {
        beacon_t more = {.address = {192, 168, 1, (uint8_t)(10 + i)}, .timestamp = 100100u + i};
        CHECK(beacon_fresh(&last, &more));
        beacon_accept(&last, &more);
        CHECK(!beacon_fresh(&last, &more));
    }
    CHECK(last.newest == 100100 + BEACON_SERVERS - 1);
}

static void test_parse_rejects_null_and_sizes(void)
{
    beacon_t beacon;
    uint8_t  data[BEACON_SIZE + 1] = {0};
    CHECK(!beacon_parse(NULL, BEACON_SIZE, &beacon));
    CHECK(!beacon_parse(data, 0, &beacon));
    CHECK(!beacon_parse(data, BEACON_SIZE, &beacon)); // no magic
}

int main(void)
{
    RUN_TEST(test_sha256_known_answers);
    RUN_TEST(test_vectors);
    RUN_TEST(test_slot_vectors);
    RUN_TEST(test_replay);
    RUN_TEST(test_old_replay_gives_way);
    RUN_TEST(test_clocks_apart);
    RUN_TEST(test_parse_rejects_null_and_sizes);
    return test_harness_summary();
}
