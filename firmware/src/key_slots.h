/*
 * The node's key slots (protocol/tunnel.md §20, firmware 0.12.0): up to 8
 * servers' keys, each a link key (the §8 node key for that slot) and a
 * signing public key (§9.1 updates). The rules for changing them, their flash
 * record and the SLOTS report. Pure C with mbedtls only (SHA-256, the P-256
 * point check), so the host tests build it; storing a record is the caller's.
 *
 * Keys are never logged or reported: only states, counters and fingerprints.
 */

#ifndef KEY_SLOTS_H
#define KEY_SLOTS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    KEY_SLOTS              = 8,
    KEY_SLOT_KEY_SIZE      = 32, // a link key
    KEY_SLOT_PUBLIC_SIZE   = 65, // a signing public key, SEC1 uncompressed P-256
    KEY_SLOT_FP_SIZE       = 8,  // a fingerprint: the first bytes of SHA-256
    KEY_SLOT_BY_USB        = 0xFE, // "changed by" for a change over USB
    // The flash record of one slot: state, counter u32, changed by, link key,
    // signing key, fingerprint of the link key it was disabled with.
    KEY_SLOT_RECORD_SIZE   = 1 + 4 + 1 + KEY_SLOT_KEY_SIZE + KEY_SLOT_PUBLIC_SIZE + KEY_SLOT_FP_SIZE,
    // SLOTS: the link's slot, then per slot: state, counter, changed by, two
    // fingerprints.
    KEY_SLOT_REPORT_ENTRY  = 1 + 4 + 1 + 2 * KEY_SLOT_FP_SIZE,
    KEY_SLOTS_REPORT_SIZE  = 1 + KEY_SLOTS * KEY_SLOT_REPORT_ENTRY,
    KEY_SLOT_SET_SIZE      = 1 + KEY_SLOT_KEY_SIZE + KEY_SLOT_PUBLIC_SIZE, // SLOT_SET's payload
    KEY_SLOT_RESULT_SIZE   = 1 + 1 + 4, // SLOT_RESULT's payload: slot, status, counter
};

typedef enum {
    KEY_SLOT_EMPTY    = 0,
    KEY_SLOT_IN_USE   = 1,
    KEY_SLOT_DISABLED = 2,
} key_slot_state_t;

// SLOT_RESULT's statuses (§20.4).
typedef enum {
    KEY_SLOT_DONE         = 0,
    KEY_SLOT_MALFORMED    = 1, // length, or a slot over 7
    KEY_SLOT_SAME_KEY     = 2, // the key a disabled slot was disabled with
    KEY_SLOT_LAST_IN_USE  = 3, // over Wi-Fi, disabling the last slot in use
    KEY_SLOT_INVALID_KEY  = 4, // an all-zero link key, or not a P-256 point
    KEY_SLOT_NOT_IN_USE   = 5, // disabling a slot that isn't in use
    KEY_SLOT_STORE_FAILED = 6, // flash (the caller's)
    KEY_SLOT_NO_MEMORY    = 7, // the signing key couldn't be checked (out of memory)
} key_slot_status_t;

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint8_t  state; // key_slot_state_t
    uint32_t counter;
    uint8_t  changed_by; // a slot number, or KEY_SLOT_BY_USB
    uint8_t  link_key[KEY_SLOT_KEY_SIZE];
    uint8_t  signing_key[KEY_SLOT_PUBLIC_SIZE];
    uint8_t  disabled_fp[KEY_SLOT_FP_SIZE]; // disabled: the link key's fingerprint
} key_slot_t;

typedef struct {
    key_slot_t slot[KEY_SLOTS];
} key_slots_t;

// =============================================================================
// Public API
// =============================================================================

// All slots empty.
void key_slots_init(key_slots_t *slots);

// Wipes every key.
void key_slots_wipe(key_slots_t *slots);

// Whether any slot is in use (with none, the built-in signing key counts).
bool key_slots_any_in_use(const key_slots_t *slots);

// Whether no slot was ever set: none in use, none disabled, none changed.
bool key_slots_never_used(const key_slots_t *slots);

// The link key / signing key of a slot in use, or NULL.
const uint8_t *key_slots_link_key(const key_slots_t *slots, uint8_t slot);
const uint8_t *key_slots_signing_key(const key_slots_t *slots, uint8_t slot);

// The first KEY_SLOT_FP_SIZE bytes of SHA-256(data).
void key_slots_fingerprint(const uint8_t *data, size_t length, uint8_t out[KEY_SLOT_FP_SIZE]);

// A slot's flash record, and back. Decoding refuses anything that doesn't
// parse (wrong size, unknown state, a slot in use without valid keys): the
// slot then reads as empty.
void key_slot_encode(const key_slot_t *slot, uint8_t out[KEY_SLOT_RECORD_SIZE]);
bool key_slot_decode(const uint8_t *data, size_t length, key_slot_t *out);

// SLOT_SET (or NET_SETUP with a slot): checks the payload (slot, link key,
// signing key) and, if it may be applied, fills `result` with the slot as it
// would be and `which` with its number. `by` is the link's slot or
// KEY_SLOT_BY_USB. Nothing in `slots` changes: the caller stores `result`,
// then puts it in place (key_slots_commit). `which` is set whenever the slot
// number could be read, for SLOT_RESULT.
key_slot_status_t key_slots_plan_set(const key_slots_t *slots, uint8_t by, const uint8_t *payload,
                                     size_t length, key_slot_t *result, uint8_t *which);

// SLOT_DISABLE, likewise. Over Wi-Fi (`by` not KEY_SLOT_BY_USB) the last slot
// in use can't be disabled.
key_slot_status_t key_slots_plan_disable(const key_slots_t *slots, uint8_t by,
                                         const uint8_t *payload, size_t length, key_slot_t *result,
                                         uint8_t *which);

// Puts a planned slot in place (and wipes `planned`).
void key_slots_commit(key_slots_t *slots, uint8_t which, key_slot_t *planned);

// SLOTS's payload (KEY_SLOTS_REPORT_SIZE bytes); `link_slot` is the slot of
// the link it goes over, or KEY_SLOT_BY_USB.
void key_slots_report(const key_slots_t *slots, uint8_t link_slot,
                      uint8_t out[KEY_SLOTS_REPORT_SIZE]);

#endif // KEY_SLOTS_H
