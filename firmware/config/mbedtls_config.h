/*
 * mbedTLS for the node's network link (gui-plan §7.1): only what the link
 * needs: ChaCha20-Poly1305, HMAC-SHA256 and X25519. No TLS, no certificates.
 * And for signed updates (docs/ota.md §9): ECDSA P-256 verification only.
 */

#ifndef MBEDTLS_CONFIG_H
#define MBEDTLS_CONFIG_H

#define MBEDTLS_CHACHA20_C
#define MBEDTLS_POLY1305_C
#define MBEDTLS_CHACHAPOLY_C
#define MBEDTLS_SHA256_C
#define MBEDTLS_MD_C
#define MBEDTLS_PLATFORM_C

// Signed updates (src/fw_sign.c): verifying ECDSA P-256 signatures. ECDSA
// needs the ASN.1 modules to build; nothing here uses them, so the linker
// drops them.
#define MBEDTLS_BIGNUM_C
#define MBEDTLS_ECP_C
#define MBEDTLS_ECP_DP_SECP256R1_ENABLED
#define MBEDTLS_ECP_NIST_OPTIM
#define MBEDTLS_ECDSA_C
#define MBEDTLS_ASN1_PARSE_C
#define MBEDTLS_ASN1_WRITE_C

// Forward secrecy on the network link (src/net_kx.c, link version 2): an
// ephemeral X25519 exchange per connection.
#define MBEDTLS_ECP_DP_CURVE25519_ENABLED
#define MBEDTLS_ECDH_C

#endif // MBEDTLS_CONFIG_H
