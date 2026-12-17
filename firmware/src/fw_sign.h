/*
 * Signed firmware updates (docs/ota.md §9, protocol/tunnel.md §9): the
 * signed message, the signature check (ECDSA P-256 with mbedtls) and the
 * anti-rollback rule. No SDK beyond mbedtls, so the host tests build it
 * against the shared vectors.
 */

#ifndef FW_SIGN_H
#define FW_SIGN_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    FW_SIGN_PUBLIC_KEY_SIZE = 65, // SEC1 uncompressed: 04 || X || Y
    FW_SIGN_SIGNATURE_SIZE  = 64, // r || s, big-endian
    FW_SIGN_TAG_SIZE        = 16,
    // tag || version (3) || size u32 LE || image SHA-256 (32)
    FW_SIGN_MESSAGE_SIZE = FW_SIGN_TAG_SIZE + 3 + 4 + 32,
};

// What starts every signed message.
// Kept byte-for-byte from the project's old name (docs/rename.md): it is
// protocol, not branding, and nodes and saved keys depend on it
// (nodes in the field check signatures over it).
#define FW_SIGN_TAG "roamba-fw-sig-v1"

// =============================================================================
// Public API
// =============================================================================

// The message the service signs for an image.
void fw_sign_message(const uint8_t version[3], uint32_t size, const uint8_t sha256[32],
                     uint8_t out[FW_SIGN_MESSAGE_SIZE]);

// What a signature check found. Only FW_SIGN_GOOD may be installed.
typedef enum {
    FW_SIGN_BAD = 0,   // not this key's signature, or a malformed key or signature
    FW_SIGN_GOOD,
    FW_SIGN_UNCHECKED, // the check couldn't run (out of memory): worth another try
} fw_sign_result_t;

// Checks that `signature` is `public_key`'s over this image's message (ECDSA
// P-256 over its SHA-256). Needs a few KB of heap while it runs.
fw_sign_result_t fw_sign_check(const uint8_t public_key[FW_SIGN_PUBLIC_KEY_SIZE],
                               const uint8_t version[3], uint32_t size, const uint8_t sha256[32],
                               const uint8_t signature[FW_SIGN_SIGNATURE_SIZE]);

// <0, 0, >0 as a is older than, the same as, or newer than b.
int fw_version_compare(const uint8_t a[3], const uint8_t b[3]);

// The oldest firmware a node goes back to when asked to (FW_VERSION_ALLOWED
// with `older`): the first that checks signatures, so a downgrade never
// leaves a node that takes unsigned updates.
#define FW_DOWNGRADE_FLOOR {0, 11, 13}

// Anti-rollback: whether an update to `candidate` may be installed by a node
// running `running`, whose stored minimum is `minimum` (NULL if none is
// stored). Nothing older than either; the same version again is fine. With
// `older` (the owner confirmed going back, docs/ota.md §9), anything from
// FW_DOWNGRADE_FLOOR up.
bool fw_version_allowed(const uint8_t candidate[3], const uint8_t running[3],
                        const uint8_t *minimum, bool older);

#endif // FW_SIGN_H
