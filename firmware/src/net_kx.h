/*
 * The key exchange of the tunnel over Wi-Fi, link version 2
 * (protocol/tunnel.md §8, firmware 0.11.14): an ephemeral X25519 exchange per
 * connection with mbedtls, and the session keys made from it, so a node key
 * that leaks later opens no recorded session. No SDK beyond mbedtls, so the
 * host tests build it against the §8.1 vectors.
 *
 * Secrets are never logged. Callers wipe the secrets they pass in once used;
 * everything this module holds on the way is wiped before it returns.
 */

#ifndef NET_KX_H
#define NET_KX_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    NET_KX_SIZE       = 32, // an X25519 secret, public key or shared secret; a key
    NET_KX_NONCE_SIZE = 16,
};

// The labels of the version 2 session keys (version 1's are "roamba n2s" and
// "roamba s2n"). All four are kept byte-for-byte from the project's old name
// (docs/rename.md): they are protocol, not branding, and nodes and saved keys
// depend on them.
#define NET_KX_LABEL_N2S "roamba v2 n2s"
#define NET_KX_LABEL_S2N "roamba v2 s2n"
// Link version 3 (key slots, protocol/tunnel.md §20.2, firmware 0.12.0).
#define NET_KX_LABEL_V3_N2S "blueteeth v3 n2s"
#define NET_KX_LABEL_V3_S2N "blueteeth v3 s2n"
// Input datagrams (§22, firmware 0.14.0): keys and the session's id, made
// from a session key.
#define NET_KX_LABEL_INPUT_N2S "blueteeth v3 input n2s"
#define NET_KX_LABEL_INPUT_S2N "blueteeth v3 input s2n"
#define NET_KX_LABEL_INPUT_ID  "blueteeth v3 input id"

// =============================================================================
// Types
// =============================================================================

// Random bytes for mbedtls's blinding of the scalar multiplication (not for
// the secret itself). Returns 0 on success, as mbedtls's f_rng.
typedef int (*net_kx_random_t)(void *context, unsigned char *out, size_t length);

// =============================================================================
// Public API
// =============================================================================

// X25519(secret, 9): the public key of a 32-byte secret (clamped here, as RFC
// 7748 says). False if mbedtls fails.
bool net_kx_public(const uint8_t secret[NET_KX_SIZE], uint8_t public_key[NET_KX_SIZE],
                   net_kx_random_t random, void *random_context);

// X25519(secret, their public key). False if mbedtls fails, or refuses their
// key (a low-order point), or the result is all zeros: the caller closes the
// connection.
bool net_kx_shared(const uint8_t secret[NET_KX_SIZE], const uint8_t their_public[NET_KX_SIZE],
                   uint8_t shared[NET_KX_SIZE], net_kx_random_t random, void *random_context);

// Both version 2 session keys: HMAC-SHA256(node key, label || node nonce ||
// service nonce || shared || node public || service public) with
// NET_KX_LABEL_N2S and NET_KX_LABEL_S2N.
bool net_kx_session_keys(const uint8_t node_key[NET_KX_SIZE],
                         const uint8_t node_nonce[NET_KX_NONCE_SIZE],
                         const uint8_t service_nonce[NET_KX_NONCE_SIZE],
                         const uint8_t shared[NET_KX_SIZE], const uint8_t node_public[NET_KX_SIZE],
                         const uint8_t service_public[NET_KX_SIZE], uint8_t n2s[NET_KX_SIZE],
                         uint8_t s2n[NET_KX_SIZE]);

// Both version 3 session keys (§20.2): as version 2, with the slot's link key
// and the slot number after the service's public key, and the v3 labels.
bool net_kx_session_keys_v3(const uint8_t link_key[NET_KX_SIZE],
                            const uint8_t node_nonce[NET_KX_NONCE_SIZE],
                            const uint8_t service_nonce[NET_KX_NONCE_SIZE],
                            const uint8_t shared[NET_KX_SIZE],
                            const uint8_t node_public[NET_KX_SIZE],
                            const uint8_t service_public[NET_KX_SIZE], uint8_t slot,
                            uint8_t n2s[NET_KX_SIZE], uint8_t s2n[NET_KX_SIZE]);

// HMAC-SHA256(key, label || each part): what the session keys above, and the
// discovery beacon's key and tag (beacon.h), are made with. The label has no
// NUL in what is signed, and may be "". False if mbedtls fails.
bool net_kx_hmac(const uint8_t key[NET_KX_SIZE], const char *label, const uint8_t *const parts[],
                 const size_t lengths[], int count, uint8_t out[NET_KX_SIZE]);

// Wipes `length` bytes so the compiler can't drop it.
void net_kx_wipe(void *buffer, size_t length);

#endif // NET_KX_H
