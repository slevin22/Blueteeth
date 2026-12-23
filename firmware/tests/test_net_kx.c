/*
 * Unit tests for net_kx (link version 2, protocol/tunnel.md §8): X25519 and
 * the session keys against the §8.1 vectors, read from tunnel.md itself (the
 * `v2 ...` lines; path in TUNNEL_MD_PATH, set by CMake), which the service's
 * Rust tests and protocol/check_link_v2.py check too. Also RFC 7748's own
 * iterated vector, the low-order keys refused, and the first record sealed
 * as net_link does.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "mbedtls/chachapoly.h"
#include "net_kx.h"
#include "test_harness.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    MAX_LINE   = 1024,
    MAX_RECORD = 64,
};

// =============================================================================
// State
// =============================================================================

// The §8.1 vectors, by name, as read from tunnel.md.
static uint8_t node_secret[32];
static uint8_t node_public[32];
static uint8_t service_secret[32];
static uint8_t service_public[32];
static uint8_t shared[32];
static uint8_t n2s[32];
static uint8_t s2n[32];
static uint8_t record_n2s[MAX_RECORD];
static uint8_t record_s2n[MAX_RECORD];
static size_t  record_n2s_size;
static size_t  record_s2n_size;
static int     vectors_found;

// The other §8.1 inputs: node key 00..1f, nonces a0.. and b0.., and the
// PING plaintext.
static uint8_t       node_key[32];
static const uint8_t PLAIN[] = {0x52, 0x4d, 0x20, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00,
                                0x00, 0x00, 0x00, 0x78, 0x56, 0x34, 0x12, 0x43, 0x5d};

// =============================================================================
// Helpers
// =============================================================================

// Fills `out` with up to `size` bytes of hex; returns how many, 0 if bad.
static size_t from_hex(const char *hex, uint8_t *out, size_t size)
{
    size_t length = strlen(hex);
    if (length % 2 != 0 || length / 2 > size) {
        return 0;
    }
    for (size_t i = 0; i < length / 2; i++) {
        unsigned int byte;
        if (sscanf(hex + 2 * i, "%2x", &byte) != 1) {
            return 0;
        }
        out[i] = (uint8_t)byte;
    }
    return length / 2;
}

// Not random: mbedtls uses these bytes only to blind the multiplication, so
// the results don't depend on them.
static int test_random(void *context, unsigned char *out, size_t length)
{
    (void)context;
    for (size_t i = 0; i < length; i++) {
        out[i] = (unsigned char)(i * 37 + 11);
    }
    return 0;
}

// Reads the `v2 <name> <hex>` lines of tunnel.md §8.1.
static void read_vectors(void)
{
    FILE *file = fopen(TUNNEL_MD_PATH, "r");
    CHECK(file != NULL);
    if (file == NULL) {
        return;
    }
    static char line[MAX_LINE];
    while (fgets(line, sizeof line, file) != NULL) {
        if (strncmp(line, "v2 ", 3) != 0) {
            continue;
        }
        line[strcspn(line, "\r\n")] = '\0';
        char *hex                   = strrchr(line, ' ');
        if (hex == NULL) {
            continue;
        }
        hex++;
        struct {
            const char *name;
            uint8_t    *out;
            size_t      size;
            size_t     *got;
        } const names[] = {
            {"v2 node secret ", node_secret, 32, NULL},
            {"v2 node public ", node_public, 32, NULL},
            {"v2 service secret ", service_secret, 32, NULL},
            {"v2 service public ", service_public, 32, NULL},
            {"v2 shared ", shared, 32, NULL},
            {"v2 n2s key ", n2s, 32, NULL},
            {"v2 s2n key ", s2n, 32, NULL},
            {"v2 record 0 (n2s) ", record_n2s, MAX_RECORD, &record_n2s_size},
            {"v2 record 0 (s2n) ", record_s2n, MAX_RECORD, &record_s2n_size},
        };
        for (size_t i = 0; i < sizeof names / sizeof names[0]; i++) {
            if (strncmp(line, names[i].name, strlen(names[i].name)) == 0) {
                size_t got = from_hex(hex, names[i].out, names[i].size);
                CHECK(got != 0);
                if (names[i].got != NULL) {
                    *names[i].got = got;
                } else {
                    CHECK(got == 32);
                }
                vectors_found++;
            }
        }
    }
    fclose(file);
    for (int i = 0; i < 32; i++) {
        node_key[i] = (uint8_t)i;
    }
}

// The first record sealed with `key`, as net_link_send does (counter 0).
static size_t seal_first(const uint8_t key[32], uint8_t *out)
{
    mbedtls_chachapoly_context context;
    mbedtls_chachapoly_init(&context);
    uint8_t nonce[12] = {0};
    size_t  length    = sizeof PLAIN + 16;
    out[0]            = (uint8_t)length;
    out[1]            = (uint8_t)(length >> 8);
    bool ok = mbedtls_chachapoly_setkey(&context, key) == 0 &&
              mbedtls_chachapoly_encrypt_and_tag(&context, sizeof PLAIN, nonce, NULL, 0, PLAIN,
                                                 &out[2], &out[2 + sizeof PLAIN]) == 0;
    mbedtls_chachapoly_free(&context);
    return ok ? 2 + length : 0;
}

// =============================================================================
// Tests
// =============================================================================

static void the_vectors_are_in_tunnel_md(void)
{
    CHECK(vectors_found == 9);
}

static void public_keys_and_the_shared_secret_match_the_vectors(void)
{
    uint8_t out[32];
    CHECK(net_kx_public(node_secret, out, test_random, NULL));
    CHECK(memcmp(out, node_public, 32) == 0);
    CHECK(net_kx_public(service_secret, out, test_random, NULL));
    CHECK(memcmp(out, service_public, 32) == 0);
    CHECK(net_kx_shared(node_secret, service_public, out, test_random, NULL));
    CHECK(memcmp(out, shared, 32) == 0);
    CHECK(net_kx_shared(service_secret, node_public, out, test_random, NULL));
    CHECK(memcmp(out, shared, 32) == 0);
}

static void session_keys_and_records_match_the_vectors(void)
{
    static const uint8_t node_nonce[16]    = {0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0,
                                              0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0, 0xa0};
    static const uint8_t service_nonce[16] = {0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0,
                                              0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0, 0xb0};
    uint8_t              to_service[32];
    uint8_t              to_node[32];
    CHECK(net_kx_session_keys(node_key, node_nonce, service_nonce, shared, node_public,
                              service_public, to_service, to_node));
    CHECK(memcmp(to_service, n2s, 32) == 0);
    CHECK(memcmp(to_node, s2n, 32) == 0);
    CHECK(memcmp(to_service, to_node, 32) != 0);

    uint8_t record[MAX_RECORD];
    CHECK(seal_first(to_service, record) == record_n2s_size);
    CHECK(memcmp(record, record_n2s, record_n2s_size) == 0);
    CHECK(seal_first(to_node, record) == record_s2n_size);
    CHECK(memcmp(record, record_s2n, record_s2n_size) == 0);

    // The public keys in the other order give other keys.
    CHECK(net_kx_session_keys(node_key, node_nonce, service_nonce, shared, service_public,
                              node_public, to_service, to_node));
    CHECK(memcmp(to_service, n2s, 32) != 0);
}

// protocol/slot-vectors.txt: link version 3 session keys (§20.2). Another slot number
// gives other keys.
static void version_3_keys_match_the_slot_vectors(void)
{
    FILE *file = fopen(SLOT_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("  can't open %s\n", SLOT_VECTORS_PATH);
        CHECK(false);
        return;
    }
    char line[1024];
    int  seen = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        char     kind[16], hex[9][80];
        unsigned slot = 0;
        if (line[0] == '#' || sscanf(line, "%15s", kind) != 1 || strcmp(kind, "v3keys") != 0) {
            continue;
        }
        CHECK(sscanf(line, "%*s %79s %79s %79s %79s %79s %79s %u %79s %79s", hex[0], hex[1], hex[2],
                     hex[3], hex[4], hex[5], &slot, hex[7], hex[8]) == 9);
        uint8_t key[32], nn[16], sn[16], sh[32], np[32], sp[32], want_n2s[32], want_s2n[32];
        CHECK(from_hex(hex[0], key, sizeof key) == 32);
        CHECK(from_hex(hex[1], nn, sizeof nn) == 16);
        CHECK(from_hex(hex[2], sn, sizeof sn) == 16);
        CHECK(from_hex(hex[3], sh, sizeof sh) == 32);
        CHECK(from_hex(hex[4], np, sizeof np) == 32);
        CHECK(from_hex(hex[5], sp, sizeof sp) == 32);
        CHECK(from_hex(hex[7], want_n2s, sizeof want_n2s) == 32);
        CHECK(from_hex(hex[8], want_s2n, sizeof want_s2n) == 32);
        uint8_t got_n2s[32], got_s2n[32];
        CHECK(net_kx_session_keys_v3(key, nn, sn, sh, np, sp, (uint8_t)slot, got_n2s, got_s2n));
        CHECK(memcmp(got_n2s, want_n2s, 32) == 0);
        CHECK(memcmp(got_s2n, want_s2n, 32) == 0);
        CHECK(memcmp(got_n2s, got_s2n, 32) != 0);
        CHECK(net_kx_session_keys_v3(key, nn, sn, sh, np, sp, (uint8_t)(slot ^ 1), got_n2s, got_s2n));
        CHECK(memcmp(got_n2s, want_n2s, 32) != 0);
        seen++;
    }
    fclose(file);
    CHECK(seen == 2);
}

// RFC 7748 §5.2: k = u = 9, then k, u = X25519(k, u), k: after one round and
// after 1000.
static void rfc_7748_iterations(void)
{
    uint8_t k[32] = {9};
    uint8_t u[32] = {9};
    uint8_t out[32];
    uint8_t expected[32];
    for (int i = 1; i <= 1000; i++) {
        CHECK(net_kx_shared(k, u, out, test_random, NULL));
        memcpy(u, k, 32);
        memcpy(k, out, 32);
        if (i == 1) {
            from_hex("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079", expected,
                     32);
            CHECK(memcmp(k, expected, 32) == 0);
        }
    }
    from_hex("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51", expected, 32);
    CHECK(memcmp(k, expected, 32) == 0);
}

static void low_order_public_keys_are_refused(void)
{
    // 0, 1, p - 1, an order-8 point, and 0 + p (a non-canonical zero):
    // https://cr.yp.to/ecdh.html#validate. Each gives an all-zero secret.
    static const char *const bad[] = {
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    };
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        uint8_t point[32];
        uint8_t out[32];
        memset(out, 0xAA, sizeof out);
        CHECK(from_hex(bad[i], point, 32) == 32);
        CHECK(!net_kx_shared(node_secret, point, out, test_random, NULL));
        uint8_t any = 0;
        for (int j = 0; j < 32; j++) {
            any |= out[j];
        }
        CHECK(any == 0); // nothing left behind
    }
}

// Not a test: how long one X25519 takes on this host, for comparison with the
// node's own `net` status line.
static void time_one_exchange(void)
{
    uint8_t out[32];
    clock_t started = clock();
    for (int i = 0; i < 100; i++) {
        net_kx_public(node_secret, out, test_random, NULL);
    }
    double us = (double)(clock() - started) * 1e6 / CLOCKS_PER_SEC / 100;
    printf("  one X25519 on this host: %.0f us\n", us);
}

// =============================================================================
// Runner
// =============================================================================

// The beacon's key, made from a label alone, and its tag, made from parts
// with no label (§18), against discovery-vectors.txt.
static void beacon_keys_and_tags_match_the_vectors(void)
{
    FILE *file = fopen(DISCOVERY_VECTORS_PATH, "r");
    CHECK(file != NULL);
    if (file == NULL) {
        return;
    }
    char line[MAX_LINE];
    int  keys = 0;
    int  tags = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        char    key_text[80];
        char    serial[20];
        char    expected_text[100];
        uint8_t key[32];
        uint8_t expected[64];
        uint8_t made[32];
        uint8_t beacon_key[32];
        if (sscanf(line, "kdisc %79s %99s", key_text, expected_text) == 2) {
            CHECK(from_hex(key_text, key, sizeof key) == sizeof key);
            CHECK(from_hex(expected_text, expected, sizeof expected) == sizeof made);
            CHECK(net_kx_hmac(key, "roamba discovery", NULL, NULL, 0, made));
            CHECK(memcmp(made, expected, sizeof made) == 0);
            keys++;
        } else if (sscanf(line, "beacon %*s %19s %79s %*s %*s %*s %*s %99s", serial, key_text,
                          expected_text) == 3) {
            CHECK(from_hex(key_text, key, sizeof key) == sizeof key);
            CHECK(from_hex(expected_text, expected, sizeof expected) == 23 + 16);
            const uint8_t *const parts[2]   = {(const uint8_t *)serial, expected};
            const size_t         lengths[2] = {strlen(serial), 23};
            CHECK(net_kx_hmac(key, "roamba discovery", NULL, NULL, 0, beacon_key));
            CHECK(net_kx_hmac(beacon_key, "", parts, lengths, 2, made));
            CHECK(memcmp(made, &expected[23], 16) == 0);
            tags++;
        }
    }
    fclose(file);
    CHECK(keys == 2 && tags == 3);
}

// The datagram keys and the session's id (§22), and a datagram each way,
// against input-vectors.txt.
static void input_keys_and_datagrams_match_the_vectors(void)
{
    enum { ID = 8, HEADER = 16, TAG = 16 };
    static const char *const names[] = {"n2s",   "s2n",          "id",          "key_n2s", "key_s2n",
                                        "batch", "datagram_n2s", "datagram_s2n"};
    enum { N2S, S2N, SESSION, KEY_N2S, KEY_S2N, BATCH, FROM_NODE, TO_NODE, COUNT };
    uint8_t value[COUNT][128];
    size_t  length[COUNT] = {0};
    FILE   *file          = fopen(INPUT_VECTORS_PATH, "r");
    CHECK(file != NULL);
    if (file == NULL) {
        return;
    }
    char line[MAX_LINE];
    while (fgets(line, sizeof line, file) != NULL) {
        char name[20];
        char text[300];
        if (line[0] != '#' && sscanf(line, "%19s %299s", name, text) == 2) {
            for (int i = 0; i < COUNT; i++) {
                if (strcmp(name, names[i]) == 0) {
                    length[i] = from_hex(text, value[i], sizeof value[i]);
                }
            }
        }
    }
    fclose(file);
    uint8_t made[32];
    CHECK(net_kx_hmac(value[N2S], NET_KX_LABEL_INPUT_N2S, NULL, NULL, 0, made));
    CHECK(length[KEY_N2S] == 32 && memcmp(made, value[KEY_N2S], 32) == 0);
    CHECK(net_kx_hmac(value[S2N], NET_KX_LABEL_INPUT_S2N, NULL, NULL, 0, made));
    CHECK(length[KEY_S2N] == 32 && memcmp(made, value[KEY_S2N], 32) == 0);
    CHECK(net_kx_hmac(value[N2S], NET_KX_LABEL_INPUT_ID, NULL, NULL, 0, made));
    CHECK(length[SESSION] == ID && memcmp(made, value[SESSION], ID) == 0);

    // Sealed in place, as net_link.c does.
    uint8_t                    datagram[128] = {0};
    uint8_t                    nonce[12]     = {5};
    mbedtls_chachapoly_context cipher;
    mbedtls_chachapoly_init(&cipher);
    memcpy(datagram, value[SESSION], ID);
    datagram[ID] = 5;
    memcpy(&datagram[HEADER], value[BATCH], length[BATCH]);
    CHECK(mbedtls_chachapoly_setkey(&cipher, value[KEY_N2S]) == 0);
    CHECK(mbedtls_chachapoly_encrypt_and_tag(&cipher, length[BATCH], nonce, datagram, HEADER,
                                             &datagram[HEADER], &datagram[HEADER],
                                             &datagram[HEADER + length[BATCH]]) == 0);
    CHECK(length[FROM_NODE] == HEADER + length[BATCH] + TAG);
    CHECK(memcmp(datagram, value[FROM_NODE], length[FROM_NODE]) == 0);

    uint8_t number[4];
    nonce[0] = 9;
    CHECK(length[TO_NODE] == HEADER + sizeof number + TAG && value[TO_NODE][ID] == 9);
    CHECK(mbedtls_chachapoly_setkey(&cipher, value[KEY_S2N]) == 0);
    CHECK(mbedtls_chachapoly_auth_decrypt(&cipher, sizeof number, nonce, value[TO_NODE], HEADER,
                                          &value[TO_NODE][HEADER + sizeof number],
                                          &value[TO_NODE][HEADER], number) == 0);
    CHECK(memcmp(number, (const uint8_t[]){4, 3, 2, 1}, sizeof number) == 0);
    mbedtls_chachapoly_free(&cipher);
}

int main(void)
{
    read_vectors();
    RUN_TEST(the_vectors_are_in_tunnel_md);
    RUN_TEST(public_keys_and_the_shared_secret_match_the_vectors);
    RUN_TEST(session_keys_and_records_match_the_vectors);
    RUN_TEST(version_3_keys_match_the_slot_vectors);
    RUN_TEST(beacon_keys_and_tags_match_the_vectors);
    RUN_TEST(input_keys_and_datagrams_match_the_vectors);
    RUN_TEST(rfc_7748_iterations);
    RUN_TEST(low_order_public_keys_are_refused);
    RUN_TEST(time_one_exchange);
    return test_harness_summary();
}
