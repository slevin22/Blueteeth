/*
 * The link version 2 key exchange. See net_kx.h and protocol/tunnel.md §8.
 */

// =============================================================================
// Includes
// =============================================================================

#include "net_kx.h"

#include <string.h>

#include "mbedtls/ecdh.h"
#include "mbedtls/ecp.h"
#include "mbedtls/md.h"
#include "mbedtls/platform_util.h"

// =============================================================================
// Helpers
// =============================================================================

// R = clamp(secret) * P on Curve25519, R's u-coordinate written little-endian
// to `out`. P is the base point when `point` is NULL; else `point` is read
// (its top bit ignored, as RFC 7748 says). For a point, `shared` uses
// mbedtls's ECDH, which also refuses the low-order points.
static bool net_kx_x25519(const uint8_t secret[NET_KX_SIZE], const uint8_t *point,
                          uint8_t out[NET_KX_SIZE], net_kx_random_t random, void *random_context)
{
    uint8_t clamped[NET_KX_SIZE];
    memcpy(clamped, secret, sizeof clamped);
    clamped[0] &= 248;
    clamped[31] &= 127;
    clamped[31] |= 64;

    mbedtls_ecp_group group;
    mbedtls_mpi       scalar;
    mbedtls_mpi       result;
    mbedtls_ecp_point other;
    mbedtls_ecp_point product;
    mbedtls_ecp_group_init(&group);
    mbedtls_mpi_init(&scalar);
    mbedtls_mpi_init(&result);
    mbedtls_ecp_point_init(&other);
    mbedtls_ecp_point_init(&product);

    bool   ok      = mbedtls_ecp_group_load(&group, MBEDTLS_ECP_DP_CURVE25519) == 0 &&
                     mbedtls_mpi_read_binary_le(&scalar, clamped, sizeof clamped) == 0;
    size_t written = 0;
    if (ok && point == NULL) {
        // For Montgomery curves the "uncompressed" form is the u-coordinate,
        // little-endian (RFC 7748).
        ok = mbedtls_ecp_mul(&group, &product, &scalar, &group.G, random, random_context) == 0 &&
             mbedtls_ecp_point_write_binary(&group, &product, MBEDTLS_ECP_PF_UNCOMPRESSED, &written,
                                            out, NET_KX_SIZE) == 0 &&
             written == NET_KX_SIZE;
    } else if (ok) {
        ok = mbedtls_ecp_point_read_binary(&group, &other, point, NET_KX_SIZE) == 0 &&
             mbedtls_ecdh_compute_shared(&group, &result, &other, &scalar, random,
                                         random_context) == 0 &&
             mbedtls_mpi_write_binary_le(&result, out, NET_KX_SIZE) == 0;
    }

    // mbedtls_mpi_free wipes the limbs it frees.
    mbedtls_ecp_point_free(&product);
    mbedtls_ecp_point_free(&other);
    mbedtls_mpi_free(&result);
    mbedtls_mpi_free(&scalar);
    mbedtls_ecp_group_free(&group);
    net_kx_wipe(clamped, sizeof clamped);
    if (!ok) {
        net_kx_wipe(out, NET_KX_SIZE);
    }
    return ok;
}

// HMAC-SHA256(key, label || the parts of a transcript: five for version 2,
// six for version 3).
static bool net_kx_hmac(const uint8_t key[NET_KX_SIZE], const char *label,
                        const uint8_t *const parts[], const size_t lengths[], int count,
                        uint8_t out[NET_KX_SIZE])
{
    const mbedtls_md_info_t *sha256 = mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
    mbedtls_md_context_t     md;
    mbedtls_md_init(&md);
    bool ok = mbedtls_md_setup(&md, sha256, 1) == 0 &&
              mbedtls_md_hmac_starts(&md, key, NET_KX_SIZE) == 0 &&
              mbedtls_md_hmac_update(&md, (const uint8_t *)label, strlen(label)) == 0;
    for (int i = 0; ok && i < count; i++) {
        ok = mbedtls_md_hmac_update(&md, parts[i], lengths[i]) == 0;
    }
    ok = ok && mbedtls_md_hmac_finish(&md, out) == 0;
    mbedtls_md_free(&md); // wipes its copy of the key
    return ok;
}

// =============================================================================
// Public API
// =============================================================================

bool net_kx_public(const uint8_t secret[NET_KX_SIZE], uint8_t public_key[NET_KX_SIZE],
                   net_kx_random_t random, void *random_context)
{
    return net_kx_x25519(secret, NULL, public_key, random, random_context);
}

bool net_kx_shared(const uint8_t secret[NET_KX_SIZE], const uint8_t their_public[NET_KX_SIZE],
                   uint8_t shared[NET_KX_SIZE], net_kx_random_t random, void *random_context)
{
    if (!net_kx_x25519(secret, their_public, shared, random, random_context)) {
        return false;
    }
    // mbedtls already refuses a zero result; checked again here, as the
    // protocol says, without an early exit.
    uint8_t any = 0;
    for (int i = 0; i < NET_KX_SIZE; i++) {
        any |= shared[i];
    }
    if (any == 0) {
        net_kx_wipe(shared, NET_KX_SIZE);
        return false;
    }
    return true;
}

bool net_kx_session_keys(const uint8_t node_key[NET_KX_SIZE],
                         const uint8_t node_nonce[NET_KX_NONCE_SIZE],
                         const uint8_t service_nonce[NET_KX_NONCE_SIZE],
                         const uint8_t shared[NET_KX_SIZE], const uint8_t node_public[NET_KX_SIZE],
                         const uint8_t service_public[NET_KX_SIZE], uint8_t n2s[NET_KX_SIZE],
                         uint8_t s2n[NET_KX_SIZE])
{
    const uint8_t *const parts[5] = {node_nonce, service_nonce, shared, node_public,
                                     service_public};
    const size_t lengths[5]       = {NET_KX_NONCE_SIZE, NET_KX_NONCE_SIZE, NET_KX_SIZE, NET_KX_SIZE,
                                     NET_KX_SIZE};
    bool         ok = net_kx_hmac(node_key, NET_KX_LABEL_N2S, parts, lengths, 5, n2s) &&
                      net_kx_hmac(node_key, NET_KX_LABEL_S2N, parts, lengths, 5, s2n);
    if (!ok) {
        net_kx_wipe(n2s, NET_KX_SIZE);
        net_kx_wipe(s2n, NET_KX_SIZE);
    }
    return ok;
}

bool net_kx_session_keys_v3(const uint8_t link_key[NET_KX_SIZE],
                            const uint8_t node_nonce[NET_KX_NONCE_SIZE],
                            const uint8_t service_nonce[NET_KX_NONCE_SIZE],
                            const uint8_t shared[NET_KX_SIZE],
                            const uint8_t node_public[NET_KX_SIZE],
                            const uint8_t service_public[NET_KX_SIZE], uint8_t slot,
                            uint8_t n2s[NET_KX_SIZE], uint8_t s2n[NET_KX_SIZE])
{
    const uint8_t *const parts[6] = {node_nonce, service_nonce, shared, node_public,
                                     service_public, &slot};
    const size_t lengths[6]       = {NET_KX_NONCE_SIZE, NET_KX_NONCE_SIZE, NET_KX_SIZE, NET_KX_SIZE,
                                     NET_KX_SIZE, 1};
    bool ok = net_kx_hmac(link_key, NET_KX_LABEL_V3_N2S, parts, lengths, 6, n2s) &&
              net_kx_hmac(link_key, NET_KX_LABEL_V3_S2N, parts, lengths, 6, s2n);
    if (!ok) {
        net_kx_wipe(n2s, NET_KX_SIZE);
        net_kx_wipe(s2n, NET_KX_SIZE);
    }
    return ok;
}

void net_kx_wipe(void *buffer, size_t length)
{
    mbedtls_platform_zeroize(buffer, length);
}
