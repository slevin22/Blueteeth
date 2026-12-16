/*
 * mbedTLS for the node's network link (gui-plan §7.1): only what the link
 * needs: ChaCha20-Poly1305 and HMAC-SHA256. No TLS, no certificates.
 */

#ifndef MBEDTLS_CONFIG_H
#define MBEDTLS_CONFIG_H

#define MBEDTLS_CHACHA20_C
#define MBEDTLS_POLY1305_C
#define MBEDTLS_CHACHAPOLY_C
#define MBEDTLS_SHA256_C
#define MBEDTLS_MD_C
#define MBEDTLS_PLATFORM_C

#endif // MBEDTLS_CONFIG_H
