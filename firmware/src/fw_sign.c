/*
 * Signed firmware updates. See fw_sign.h and docs/ota.md §9.
 */

// =============================================================================
// Includes
// =============================================================================

#include "fw_sign.h"

#include <string.h>

#include "mbedtls/bignum.h"
#include "mbedtls/ecdsa.h"
#include "mbedtls/ecp.h"
#include "mbedtls/sha256.h"

// =============================================================================
// Helpers
// =============================================================================

// Only what mbedtls returns for a signature or key that is wrong counts as
// bad; anything else (no memory above all) means the check didn't run.
static fw_sign_result_t fw_sign_result(int error)
{
    switch (error) {
    case 0:
        return FW_SIGN_GOOD;
    case MBEDTLS_ERR_ECP_VERIFY_FAILED:
    case MBEDTLS_ERR_ECP_BAD_INPUT_DATA:
    case MBEDTLS_ERR_ECP_INVALID_KEY:
    case MBEDTLS_ERR_ECP_FEATURE_UNAVAILABLE:
        return FW_SIGN_BAD;
    default:
        return FW_SIGN_UNCHECKED;
    }
}

// =============================================================================
// Public API
// =============================================================================

void fw_sign_message(const uint8_t version[3], uint32_t size, const uint8_t sha256[32],
                     uint8_t out[FW_SIGN_MESSAGE_SIZE])
{
    memcpy(out, FW_SIGN_TAG, FW_SIGN_TAG_SIZE);
    memcpy(out + FW_SIGN_TAG_SIZE, version, 3);
    uint8_t *at = out + FW_SIGN_TAG_SIZE + 3;
    at[0]       = (uint8_t)size;
    at[1]       = (uint8_t)(size >> 8);
    at[2]       = (uint8_t)(size >> 16);
    at[3]       = (uint8_t)(size >> 24);
    memcpy(at + 4, sha256, 32);
}

fw_sign_result_t fw_sign_check(const uint8_t public_key[FW_SIGN_PUBLIC_KEY_SIZE],
                               const uint8_t version[3], uint32_t size, const uint8_t sha256[32],
                               const uint8_t signature[FW_SIGN_SIGNATURE_SIZE])
{
    uint8_t message[FW_SIGN_MESSAGE_SIZE];
    uint8_t hash[32];
    fw_sign_message(version, size, sha256, message);
    if (mbedtls_sha256(message, sizeof message, hash, 0) != 0) {
        return FW_SIGN_UNCHECKED;
    }
    if (public_key[0] != 0x04) {
        return FW_SIGN_BAD;
    }
    mbedtls_ecp_group group;
    mbedtls_ecp_point key;
    mbedtls_mpi       r;
    mbedtls_mpi       s;
    mbedtls_ecp_group_init(&group);
    mbedtls_ecp_point_init(&key);
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);
    // Every step must succeed; mbedtls_ecdsa_verify also refuses r or s
    // outside 1..n-1.
    int error = mbedtls_ecp_group_load(&group, MBEDTLS_ECP_DP_SECP256R1);
    if (error == 0) {
        error = mbedtls_ecp_point_read_binary(&group, &key, public_key, FW_SIGN_PUBLIC_KEY_SIZE);
    }
    if (error == 0) {
        error = mbedtls_ecp_check_pubkey(&group, &key);
    }
    if (error == 0) {
        error = mbedtls_mpi_read_binary(&r, signature, 32);
    }
    if (error == 0) {
        error = mbedtls_mpi_read_binary(&s, signature + 32, 32);
    }
    if (error == 0) {
        error = mbedtls_ecdsa_verify(&group, hash, sizeof hash, &key, &r, &s);
    }
    mbedtls_mpi_free(&s);
    mbedtls_mpi_free(&r);
    mbedtls_ecp_point_free(&key);
    mbedtls_ecp_group_free(&group);
    return fw_sign_result(error);
}

int fw_version_compare(const uint8_t a[3], const uint8_t b[3])
{
    for (int i = 0; i < 3; i++) {
        if (a[i] != b[i]) {
            return a[i] < b[i] ? -1 : 1;
        }
    }
    return 0;
}

bool fw_version_allowed(const uint8_t candidate[3], const uint8_t running[3],
                        const uint8_t *minimum, bool older)
{
    if (older) {
        static const uint8_t floor[3] = FW_DOWNGRADE_FLOOR;
        return fw_version_compare(candidate, floor) >= 0;
    }
    if (fw_version_compare(candidate, running) < 0) {
        return false;
    }
    return minimum == NULL || fw_version_compare(candidate, minimum) >= 0;
}
