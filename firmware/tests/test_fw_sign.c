/*
 * Unit tests for fw_sign: the signature check against the shared vectors in
 * protocol/vectors.txt (the `fwsig` lines; path in TUNNEL_VECTORS_PATH, set
 * by CMake), and the anti-rollback rule. The service's Rust tests check the
 * same vectors.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "fw_sign.h"
#include "mbedtls/platform.h"
#include "test_harness.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    MAX_LINE = 16 * 1024, // the longest frame vector, in hex
};

// =============================================================================
// State
// =============================================================================

static char line[MAX_LINE];

// The allocation that fails (counted from 1), or 0 for none.
static int alloc_fail_at;
static int alloc_count;

// =============================================================================
// Helpers
// =============================================================================

static bool from_hex(const char *hex, uint8_t *out, size_t size)
{
    if (hex == NULL || strlen(hex) != 2 * size) {
        return false;
    }
    for (size_t i = 0; i < size; i++) {
        unsigned int byte;
        if (sscanf(hex + 2 * i, "%2x", &byte) != 1) {
            return false;
        }
        out[i] = (uint8_t)byte;
    }
    return true;
}

static void *counting_calloc(size_t count, size_t size)
{
    alloc_count++;
    return alloc_count == alloc_fail_at ? NULL : calloc(count, size);
}

// =============================================================================
// Tests
// =============================================================================

static void signatures_match_the_vectors(void)
{
    FILE *file = fopen(TUNNEL_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("can't open %s\n", TUNNEL_VECTORS_PATH);
        exit(1);
    }
    int count = 0;
    int good  = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        line[strcspn(line, "\r\n")] = '\0';
        char *kind                  = strtok(line, " ");
        if (kind == NULL || strcmp(kind, "fwsig") != 0) {
            continue;
        }
        const char *name = strtok(NULL, " ");
        uint8_t     key[FW_SIGN_PUBLIC_KEY_SIZE];
        uint8_t     version[3];
        uint8_t     hash[32];
        uint8_t     signature[FW_SIGN_SIGNATURE_SIZE];
        bool        parsed    = from_hex(strtok(NULL, " "), key, sizeof key) &&
                                from_hex(strtok(NULL, " "), version, sizeof version);
        const char *size_text = strtok(NULL, " ");
        parsed = parsed && size_text != NULL && from_hex(strtok(NULL, " "), hash, sizeof hash) &&
                 from_hex(strtok(NULL, " "), signature, sizeof signature);
        const char *result = strtok(NULL, " ");
        CHECK(parsed && result != NULL);
        if (!parsed || result == NULL) {
            continue;
        }
        uint32_t size     = (uint32_t)strtoul(size_text, NULL, 10);
        bool     expected = strcmp(result, "ok") == 0;
        bool     verified =
            fw_sign_check(key, version, size, hash, signature) == FW_SIGN_GOOD;
        if (verified != expected) {
            printf("  FAIL fwsig %s: %s, expected %s\n", name, verified ? "ok" : "bad", result);
        }
        CHECK(verified == expected);
        count++;
        good += expected ? 1 : 0;
    }
    fclose(file);
    printf("  %d signature vectors, %d good\n", count, good);
    CHECK(count >= 6 && good >= 1 && good < count);
}

static void the_message_is_tag_version_size_hash(void)
{
    uint8_t version[3] = {0, 11, 13};
    uint8_t hash[32];
    memset(hash, 0xAB, sizeof hash);
    uint8_t message[FW_SIGN_MESSAGE_SIZE];
    fw_sign_message(version, 0x00112233, hash, message);
    CHECK(FW_SIGN_MESSAGE_SIZE == 55);
    CHECK(memcmp(message, "roamba-fw-sig-v1", 16) == 0);
    CHECK(message[16] == 0 && message[17] == 11 && message[18] == 13);
    CHECK(message[19] == 0x33 && message[20] == 0x22 && message[21] == 0x11 && message[22] == 0);
    CHECK(memcmp(message + 23, hash, 32) == 0);
}

static void malformed_keys_are_refused(void)
{
    uint8_t key[FW_SIGN_PUBLIC_KEY_SIZE];
    uint8_t version[3] = {0, 11, 13};
    uint8_t hash[32]   = {0};
    uint8_t signature[FW_SIGN_SIGNATURE_SIZE];
    memset(key, 0x11, sizeof key);
    memset(signature, 0x22, sizeof signature);
    key[0] = 0x04; // not on the curve
    CHECK(fw_sign_check(key, version, 1, hash, signature) == FW_SIGN_BAD);
    memset(key, 0, sizeof key); // not even a point
    CHECK(fw_sign_check(key, version, 1, hash, signature) == FW_SIGN_BAD);
}

// The first good vector, checked with each allocation failing in turn: short
// of memory is never "wrong key" and never lets a bad signature in.
static void no_memory_is_not_a_bad_signature(void)
{
    uint8_t key[FW_SIGN_PUBLIC_KEY_SIZE];
    uint8_t version[3];
    uint8_t hash[32];
    uint8_t signature[FW_SIGN_SIGNATURE_SIZE];
    char    size_text[16];
    char    result[8] = "";
    FILE   *file      = fopen(TUNNEL_VECTORS_PATH, "r");
    while (file != NULL && fgets(line, sizeof line, file) != NULL && strcmp(result, "ok") != 0) {
        char key_hex[131];
        char version_hex[7];
        char hash_hex[65];
        char signature_hex[129];
        if (sscanf(line, "fwsig %*s %130s %6s %15s %64s %128s %7s", key_hex, version_hex,
                   size_text, hash_hex, signature_hex, result) != 6 ||
            !from_hex(key_hex, key, sizeof key) ||
            !from_hex(version_hex, version, sizeof version) ||
            !from_hex(hash_hex, hash, sizeof hash) ||
            !from_hex(signature_hex, signature, sizeof signature)) {
            result[0] = '\0';
        }
    }
    if (file != NULL) {
        fclose(file);
    }
    CHECK(strcmp(result, "ok") == 0);
    if (strcmp(result, "ok") != 0) {
        return;
    }
    uint32_t size = (uint32_t)strtoul(size_text, NULL, 10);
    mbedtls_platform_set_calloc_free(counting_calloc, free);
    alloc_fail_at = 0;
    alloc_count   = 0;
    CHECK(fw_sign_check(key, version, size, hash, signature) == FW_SIGN_GOOD);
    int total = alloc_count;
    CHECK(total > 0);
    int wrong = 0;
    for (int bent = 0; bent < 2; bent++) {
        hash[0] ^= (uint8_t)bent;
        for (int at = 1; at <= total; at++) {
            alloc_fail_at              = at;
            alloc_count                = 0;
            fw_sign_result_t result_at = fw_sign_check(key, version, size, hash, signature);
            // A bent hash may take fewer allocations, so end as plainly bad.
            bool right = result_at == FW_SIGN_UNCHECKED || (bent && result_at == FW_SIGN_BAD);
            wrong += right ? 0 : 1;
        }
    }
    mbedtls_platform_set_calloc_free(calloc, free);
    printf("  %d allocations, each failed in turn\n", total);
    CHECK(wrong == 0);
}

static void older_versions_are_refused(void)
{
    const uint8_t running[3] = {0, 11, 13};
    const uint8_t minimum[3] = {0, 12, 0};
    const uint8_t older[3]   = {0, 11, 12};
    const uint8_t newer[3]   = {0, 11, 14};
    const uint8_t major[3]   = {1, 0, 0};
    const uint8_t between[3] = {0, 11, 20};

    CHECK(fw_version_compare(older, running) < 0);
    CHECK(fw_version_compare(running, running) == 0);
    CHECK(fw_version_compare(major, newer) > 0);

    // No stored minimum: the running version is the floor.
    CHECK(fw_version_allowed(newer, running, NULL, false));
    CHECK(fw_version_allowed(running, running, NULL, false)); // the same again: fine
    CHECK(!fw_version_allowed(older, running, NULL, false));
    // A stored minimum above the running version (after a BOOTSEL
    // downgrade not yet confirmed) still holds.
    CHECK(!fw_version_allowed(between, running, minimum, false));
    CHECK(fw_version_allowed(minimum, running, minimum, false));
    CHECK(fw_version_allowed(major, running, minimum, false));
    // A lower stored minimum doesn't let anything below the running one in.
    CHECK(!fw_version_allowed(older, running, older, false));
    // Going back when asked: anything from the floor up, never below it
    // (older than 0.11.13 takes unsigned updates).
    const uint8_t floor[3]       = FW_DOWNGRADE_FLOOR;
    const uint8_t below_floor[3] = {0, 11, 12};
    CHECK(fw_version_allowed(floor, running, minimum, true));
    CHECK(fw_version_allowed(between, newer, minimum, true));
    CHECK(fw_version_allowed(newer, running, minimum, true));
    CHECK(!fw_version_allowed(below_floor, running, NULL, true));
    CHECK(!fw_version_allowed(below_floor, running, below_floor, true));
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    RUN_TEST(signatures_match_the_vectors);
    RUN_TEST(the_message_is_tag_version_size_hash);
    RUN_TEST(malformed_keys_are_refused);
    RUN_TEST(no_memory_is_not_a_bad_signature);
    RUN_TEST(older_versions_are_refused);
    return test_harness_summary();
}
