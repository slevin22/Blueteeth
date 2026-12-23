/*
 * The node's key slots. See key_slots.h and protocol/tunnel.md §20.
 */

// =============================================================================
// Includes
// =============================================================================

#include "key_slots.h"

#include <string.h>

#include "mbedtls/ecp.h"
#include "mbedtls/platform_util.h"
#include "mbedtls/sha256.h"

// =============================================================================
// Helpers
// =============================================================================

static void key_slots_put_u32(uint8_t *at, uint32_t value)
{
    at[0] = (uint8_t)value;
    at[1] = (uint8_t)(value >> 8);
    at[2] = (uint8_t)(value >> 16);
    at[3] = (uint8_t)(value >> 24);
}

static uint32_t key_slots_get_u32(const uint8_t *at)
{
    return (uint32_t)at[0] | ((uint32_t)at[1] << 8) | ((uint32_t)at[2] << 16) |
           ((uint32_t)at[3] << 24);
}

static bool key_slots_all_zero(const uint8_t *data, size_t length)
{
    uint8_t any = 0;
    for (size_t i = 0; i < length; i++) {
        any |= data[i];
    }
    return any == 0;
}

// Whether `key` is an uncompressed point on P-256. KEY_SLOT_DONE if it is,
// KEY_SLOT_INVALID_KEY if not, KEY_SLOT_NO_MEMORY if mbedtls couldn't tell.
static key_slot_status_t key_slots_check_point(const uint8_t key[KEY_SLOT_PUBLIC_SIZE])
{
    if (key[0] != 0x04) {
        return KEY_SLOT_INVALID_KEY;
    }
    mbedtls_ecp_group group;
    mbedtls_ecp_point point;
    mbedtls_ecp_group_init(&group);
    mbedtls_ecp_point_init(&point);
    int error = mbedtls_ecp_group_load(&group, MBEDTLS_ECP_DP_SECP256R1);
    if (error == 0) {
        error = mbedtls_ecp_point_read_binary(&group, &point, key, KEY_SLOT_PUBLIC_SIZE);
    }
    if (error == 0) {
        error = mbedtls_ecp_check_pubkey(&group, &point);
    }
    mbedtls_ecp_point_free(&point);
    mbedtls_ecp_group_free(&group);
    switch (error) {
    case 0:
        return KEY_SLOT_DONE;
    case MBEDTLS_ERR_ECP_BAD_INPUT_DATA:
    case MBEDTLS_ERR_ECP_INVALID_KEY:
    case MBEDTLS_ERR_ECP_FEATURE_UNAVAILABLE:
        return KEY_SLOT_INVALID_KEY;
    default:
        return KEY_SLOT_NO_MEMORY;
    }
}

static int key_slots_in_use(const key_slots_t *slots)
{
    int count = 0;
    for (int i = 0; i < KEY_SLOTS; i++) {
        count += slots->slot[i].state == KEY_SLOT_IN_USE;
    }
    return count;
}

// =============================================================================
// Public API
// =============================================================================

void key_slots_init(key_slots_t *slots)
{
    memset(slots, 0, sizeof *slots);
}

void key_slots_wipe(key_slots_t *slots)
{
    mbedtls_platform_zeroize(slots, sizeof *slots);
}

bool key_slots_any_in_use(const key_slots_t *slots)
{
    return key_slots_in_use(slots) > 0;
}

bool key_slots_never_used(const key_slots_t *slots)
{
    for (int i = 0; i < KEY_SLOTS; i++) {
        if (slots->slot[i].state != KEY_SLOT_EMPTY || slots->slot[i].counter != 0) {
            return false;
        }
    }
    return true;
}

const uint8_t *key_slots_link_key(const key_slots_t *slots, uint8_t slot)
{
    return slot < KEY_SLOTS && slots->slot[slot].state == KEY_SLOT_IN_USE
               ? slots->slot[slot].link_key
               : NULL;
}

const uint8_t *key_slots_signing_key(const key_slots_t *slots, uint8_t slot)
{
    return slot < KEY_SLOTS && slots->slot[slot].state == KEY_SLOT_IN_USE
               ? slots->slot[slot].signing_key
               : NULL;
}

void key_slots_fingerprint(const uint8_t *data, size_t length, uint8_t out[KEY_SLOT_FP_SIZE])
{
    uint8_t hash[32];
    if (mbedtls_sha256(data, length, hash, 0) != 0) {
        memset(hash, 0, sizeof hash);
    }
    memcpy(out, hash, KEY_SLOT_FP_SIZE);
}

void key_slot_encode(const key_slot_t *slot, uint8_t out[KEY_SLOT_RECORD_SIZE])
{
    uint8_t *at = out;
    *at++       = slot->state;
    key_slots_put_u32(at, slot->counter);
    at += 4;
    *at++ = slot->changed_by;
    memcpy(at, slot->link_key, KEY_SLOT_KEY_SIZE);
    at += KEY_SLOT_KEY_SIZE;
    memcpy(at, slot->signing_key, KEY_SLOT_PUBLIC_SIZE);
    at += KEY_SLOT_PUBLIC_SIZE;
    memcpy(at, slot->disabled_fp, KEY_SLOT_FP_SIZE);
}

bool key_slot_decode(const uint8_t *data, size_t length, key_slot_t *out)
{
    memset(out, 0, sizeof *out);
    if (data == NULL || length != KEY_SLOT_RECORD_SIZE || data[0] > KEY_SLOT_DISABLED) {
        return false;
    }
    const uint8_t *at = data;
    out->state        = *at++;
    out->counter      = key_slots_get_u32(at);
    at += 4;
    out->changed_by = *at++;
    memcpy(out->link_key, at, KEY_SLOT_KEY_SIZE);
    at += KEY_SLOT_KEY_SIZE;
    memcpy(out->signing_key, at, KEY_SLOT_PUBLIC_SIZE);
    at += KEY_SLOT_PUBLIC_SIZE;
    memcpy(out->disabled_fp, at, KEY_SLOT_FP_SIZE);
    // A slot in use needs a link key and a signing key that looks like one
    // (the point itself was checked when it was set).
    if (out->state == KEY_SLOT_IN_USE &&
        (key_slots_all_zero(out->link_key, KEY_SLOT_KEY_SIZE) || out->signing_key[0] != 0x04)) {
        mbedtls_platform_zeroize(out, sizeof *out);
        return false;
    }
    return true;
}

key_slot_status_t key_slots_plan_set(const key_slots_t *slots, uint8_t by, const uint8_t *payload,
                                     size_t length, key_slot_t *result, uint8_t *which)
{
    memset(result, 0, sizeof *result);
    if (payload == NULL || length < 1) {
        return KEY_SLOT_MALFORMED;
    }
    *which = payload[0];
    if (length != KEY_SLOT_SET_SIZE || payload[0] >= KEY_SLOTS) {
        return KEY_SLOT_MALFORMED;
    }
    const uint8_t    *link_key    = &payload[1];
    const uint8_t    *signing_key = &payload[1 + KEY_SLOT_KEY_SIZE];
    const key_slot_t *current     = &slots->slot[payload[0]];
    if (key_slots_all_zero(link_key, KEY_SLOT_KEY_SIZE)) {
        return KEY_SLOT_INVALID_KEY;
    }
    if (current->state == KEY_SLOT_DISABLED) {
        uint8_t fp[KEY_SLOT_FP_SIZE];
        key_slots_fingerprint(link_key, KEY_SLOT_KEY_SIZE, fp);
        if (memcmp(fp, current->disabled_fp, KEY_SLOT_FP_SIZE) == 0) {
            return KEY_SLOT_SAME_KEY;
        }
    }
    key_slot_status_t point = key_slots_check_point(signing_key);
    if (point != KEY_SLOT_DONE) {
        return point;
    }
    result->state      = KEY_SLOT_IN_USE;
    result->counter    = current->counter + 1;
    result->changed_by = by;
    memcpy(result->link_key, link_key, KEY_SLOT_KEY_SIZE);
    memcpy(result->signing_key, signing_key, KEY_SLOT_PUBLIC_SIZE);
    return KEY_SLOT_DONE;
}

key_slot_status_t key_slots_plan_disable(const key_slots_t *slots, uint8_t by,
                                         const uint8_t *payload, size_t length, key_slot_t *result,
                                         uint8_t *which)
{
    memset(result, 0, sizeof *result);
    if (payload == NULL || length < 1) {
        return KEY_SLOT_MALFORMED;
    }
    *which = payload[0];
    if (length != 1 || payload[0] >= KEY_SLOTS) {
        return KEY_SLOT_MALFORMED;
    }
    const key_slot_t *current = &slots->slot[payload[0]];
    if (current->state != KEY_SLOT_IN_USE) {
        return KEY_SLOT_NOT_IN_USE;
    }
    if (by != KEY_SLOT_BY_USB && key_slots_in_use(slots) <= 1) {
        return KEY_SLOT_LAST_IN_USE;
    }
    result->state      = KEY_SLOT_DISABLED;
    result->counter    = current->counter + 1;
    result->changed_by = by;
    key_slots_fingerprint(current->link_key, KEY_SLOT_KEY_SIZE, result->disabled_fp);
    return KEY_SLOT_DONE;
}

void key_slots_commit(key_slots_t *slots, uint8_t which, key_slot_t *planned)
{
    if (which >= KEY_SLOTS) {
        return;
    }
    mbedtls_platform_zeroize(&slots->slot[which], sizeof slots->slot[which]);
    slots->slot[which] = *planned;
    mbedtls_platform_zeroize(planned, sizeof *planned);
}

void key_slots_report(const key_slots_t *slots, uint8_t link_slot,
                      uint8_t out[KEY_SLOTS_REPORT_SIZE])
{
    uint8_t *at = out;
    *at++       = link_slot;
    for (int i = 0; i < KEY_SLOTS; i++) {
        const key_slot_t *slot = &slots->slot[i];
        *at++                  = slot->state;
        key_slots_put_u32(at, slot->counter);
        at += 4;
        *at++ = slot->changed_by;
        if (slot->state == KEY_SLOT_IN_USE) {
            key_slots_fingerprint(slot->link_key, KEY_SLOT_KEY_SIZE, at);
            key_slots_fingerprint(slot->signing_key, KEY_SLOT_PUBLIC_SIZE, at + KEY_SLOT_FP_SIZE);
        } else if (slot->state == KEY_SLOT_DISABLED) {
            memcpy(at, slot->disabled_fp, KEY_SLOT_FP_SIZE);
            memset(at + KEY_SLOT_FP_SIZE, 0, KEY_SLOT_FP_SIZE);
        } else {
            memset(at, 0, 2 * KEY_SLOT_FP_SIZE);
        }
        at += 2 * KEY_SLOT_FP_SIZE;
    }
}
