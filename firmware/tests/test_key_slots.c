/*
 * Unit tests for key_slots: the record encoding, the SLOT_SET and
 * SLOT_DISABLE rules, the SLOTS report and the fingerprint
 * (protocol/tunnel.md §20).
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "key_slots.h"
#include "test_harness.h"

// =============================================================================
// Constants
// =============================================================================

// The P-256 generator point G, SEC1 uncompressed: a valid public key.
static const uint8_t P256_G[KEY_SLOT_PUBLIC_SIZE] = {
    0x04, 0x6B, 0x17, 0xD1, 0xF2, 0xE1, 0x2C, 0x42, 0x47, 0xF8, 0xBC, 0xE6, 0xE5, 0x63, 0xA4, 0x40,
    0xF2, 0x77, 0x03, 0x7D, 0x81, 0x2D, 0xEB, 0x33, 0xA0, 0xF4, 0xA1, 0x39, 0x45, 0xD8, 0x98, 0xC2,
    0x96, 0x4F, 0xE3, 0x42, 0xE2, 0xFE, 0x1A, 0x7F, 0x9B, 0x8E, 0xE7, 0xEB, 0x4A, 0x7C, 0x0F, 0x9E,
    0x16, 0x2B, 0xCE, 0x33, 0x57, 0x6B, 0x31, 0x5E, 0xCE, 0xCB, 0xB6, 0x40, 0x68, 0x37, 0xBF, 0x51,
    0xF5,
};

// =============================================================================
// Helpers
// =============================================================================

// A SLOT_SET payload: slot, link key (every byte `key_fill`), signing key.
static void make_set(uint8_t out[KEY_SLOT_SET_SIZE], uint8_t slot, uint8_t key_fill,
                     const uint8_t signing[KEY_SLOT_PUBLIC_SIZE])
{
    out[0] = slot;
    memset(out + 1, key_fill, KEY_SLOT_KEY_SIZE);
    memcpy(out + 1 + KEY_SLOT_KEY_SIZE, signing, KEY_SLOT_PUBLIC_SIZE);
}

// Sets a slot through plan and commit; returns the status.
static key_slot_status_t set_slot(key_slots_t *slots, uint8_t by, uint8_t slot, uint8_t key_fill)
{
    uint8_t           payload[KEY_SLOT_SET_SIZE];
    key_slot_t        result;
    uint8_t           which = 0xFF;
    key_slot_status_t status;
    make_set(payload, slot, key_fill, P256_G);
    status = key_slots_plan_set(slots, by, payload, sizeof payload, &result, &which);
    if (status == KEY_SLOT_DONE) {
        key_slots_commit(slots, which, &result);
    }
    return status;
}

static key_slot_status_t disable_slot(key_slots_t *slots, uint8_t by, uint8_t slot)
{
    key_slot_t        result;
    uint8_t           which = 0xFF;
    key_slot_status_t status = key_slots_plan_disable(slots, by, &slot, 1, &result, &which);
    if (status == KEY_SLOT_DONE) {
        key_slots_commit(slots, which, &result);
    }
    return status;
}

static bool all_zero(const uint8_t *data, size_t length)
{
    for (size_t i = 0; i < length; i++) {
        if (data[i] != 0) {
            return false;
        }
    }
    return true;
}

// =============================================================================
// Tests
// =============================================================================

static void test_init(void)
{
    key_slots_t slots;
    memset(&slots, 0xAA, sizeof slots);
    key_slots_init(&slots);
    for (int i = 0; i < KEY_SLOTS; i++) {
        CHECK(slots.slot[i].state == KEY_SLOT_EMPTY);
        CHECK(slots.slot[i].counter == 0);
        CHECK(key_slots_link_key(&slots, (uint8_t)i) == NULL);
        CHECK(key_slots_signing_key(&slots, (uint8_t)i) == NULL);
    }
    CHECK(!key_slots_any_in_use(&slots));
    CHECK(key_slots_link_key(&slots, KEY_SLOTS) == NULL);
    CHECK(key_slots_signing_key(&slots, KEY_SLOT_BY_USB) == NULL);
}

static void test_wipe(void)
{
    key_slots_t slots;
    key_slots_init(&slots);
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 2, 0x33) == KEY_SLOT_DONE);
    CHECK(key_slots_any_in_use(&slots));
    key_slots_wipe(&slots);
    CHECK(!key_slots_any_in_use(&slots));
    CHECK(all_zero((const uint8_t *)&slots, sizeof slots));
}

static void test_accessors(void)
{
    key_slots_t slots;
    key_slots_init(&slots);
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 3, 0x44) == KEY_SLOT_DONE);
    CHECK(key_slots_any_in_use(&slots));
    const uint8_t *link = key_slots_link_key(&slots, 3);
    const uint8_t *sign = key_slots_signing_key(&slots, 3);
    CHECK(link != NULL && link[0] == 0x44 && link[31] == 0x44);
    CHECK(sign != NULL && memcmp(sign, P256_G, KEY_SLOT_PUBLIC_SIZE) == 0);
    CHECK(key_slots_link_key(&slots, 2) == NULL);
    CHECK(disable_slot(&slots, KEY_SLOT_BY_USB, 3) == KEY_SLOT_DONE);
    CHECK(key_slots_link_key(&slots, 3) == NULL);
    CHECK(key_slots_signing_key(&slots, 3) == NULL);
    CHECK(!key_slots_any_in_use(&slots));
}

static void test_encode_decode(void)
{
    uint8_t    record[KEY_SLOT_RECORD_SIZE];
    key_slot_t in;
    key_slot_t out;

    // In use.
    memset(&in, 0, sizeof in);
    in.state      = KEY_SLOT_IN_USE;
    in.counter    = 0x01020304;
    in.changed_by = 5;
    memset(in.link_key, 0x77, sizeof in.link_key);
    memcpy(in.signing_key, P256_G, sizeof in.signing_key);
    key_slot_encode(&in, record);
    CHECK(record[0] == KEY_SLOT_IN_USE);
    CHECK(record[1] == 0x04 && record[2] == 0x03 && record[3] == 0x02 && record[4] == 0x01);
    CHECK(record[5] == 5);
    CHECK(key_slot_decode(record, sizeof record, &out));
    CHECK(memcmp(&in, &out, sizeof in) == 0);

    // Disabled.
    memset(&in, 0, sizeof in);
    in.state      = KEY_SLOT_DISABLED;
    in.counter    = 9;
    in.changed_by = KEY_SLOT_BY_USB;
    memset(in.disabled_fp, 0x5A, sizeof in.disabled_fp);
    key_slot_encode(&in, record);
    CHECK(key_slot_decode(record, sizeof record, &out));
    CHECK(memcmp(&in, &out, sizeof in) == 0);

    // Empty.
    memset(&in, 0, sizeof in);
    key_slot_encode(&in, record);
    CHECK(key_slot_decode(record, sizeof record, &out));
    CHECK(out.state == KEY_SLOT_EMPTY);
    CHECK(memcmp(&in, &out, sizeof in) == 0);
}

static void test_decode_refuses(void)
{
    uint8_t    record[KEY_SLOT_RECORD_SIZE];
    key_slot_t in;
    key_slot_t out;

    memset(&in, 0, sizeof in);
    in.state   = KEY_SLOT_IN_USE;
    in.counter = 1;
    memset(in.link_key, 0x11, sizeof in.link_key);
    memcpy(in.signing_key, P256_G, sizeof in.signing_key);
    key_slot_encode(&in, record);
    CHECK(key_slot_decode(record, sizeof record, &out));

    // Wrong length.
    CHECK(!key_slot_decode(record, sizeof record - 1, &out));
    CHECK(all_zero((const uint8_t *)&out, sizeof out));
    CHECK(!key_slot_decode(record, sizeof record + 1, &out));
    CHECK(!key_slot_decode(record, 0, &out));
    CHECK(!key_slot_decode(NULL, sizeof record, &out));

    // State 3.
    uint8_t bad[KEY_SLOT_RECORD_SIZE];
    memcpy(bad, record, sizeof bad);
    bad[0] = 3;
    CHECK(!key_slot_decode(bad, sizeof bad, &out));
    CHECK(all_zero((const uint8_t *)&out, sizeof out));

    // In use with an all-zero link key.
    memcpy(bad, record, sizeof bad);
    memset(bad + 6, 0, KEY_SLOT_KEY_SIZE);
    CHECK(!key_slot_decode(bad, sizeof bad, &out));
    CHECK(all_zero((const uint8_t *)&out, sizeof out));

    // In use with a signing key not starting 0x04.
    memcpy(bad, record, sizeof bad);
    bad[6 + KEY_SLOT_KEY_SIZE] = 0x02;
    CHECK(!key_slot_decode(bad, sizeof bad, &out));
    CHECK(all_zero((const uint8_t *)&out, sizeof out));
}

static void test_plan_set_malformed(void)
{
    key_slots_t slots;
    key_slot_t  result;
    uint8_t     which;
    uint8_t     payload[KEY_SLOT_SET_SIZE + 1];
    key_slots_init(&slots);
    make_set(payload, 1, 0x22, P256_G);

    // Wrong length: `which` is still read from byte 0.
    which = 0xFF;
    CHECK(key_slots_plan_set(&slots, 0, payload, KEY_SLOT_SET_SIZE - 1, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == 1);
    which = 0xFF;
    CHECK(key_slots_plan_set(&slots, 0, payload, KEY_SLOT_SET_SIZE + 1, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == 1);
    which = 0xFF;
    CHECK(key_slots_plan_set(&slots, 0, payload, 1, &result, &which) == KEY_SLOT_MALFORMED);
    CHECK(which == 1);

    // Empty payload: nothing to read.
    which = 0xEE;
    CHECK(key_slots_plan_set(&slots, 0, payload, 0, &result, &which) == KEY_SLOT_MALFORMED);
    CHECK(which == 0xEE);
    CHECK(key_slots_plan_set(&slots, 0, NULL, KEY_SLOT_SET_SIZE, &result, &which) ==
          KEY_SLOT_MALFORMED);

    // Slot over 7.
    payload[0] = KEY_SLOTS;
    which      = 0xFF;
    CHECK(key_slots_plan_set(&slots, 0, payload, KEY_SLOT_SET_SIZE, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == KEY_SLOTS);
    CHECK(all_zero((const uint8_t *)&result, sizeof result));
}

static void test_plan_set_invalid_keys(void)
{
    key_slots_t slots;
    key_slot_t  result;
    uint8_t     which;
    uint8_t     payload[KEY_SLOT_SET_SIZE];
    uint8_t     bad_point[KEY_SLOT_PUBLIC_SIZE];
    key_slots_init(&slots);

    // All-zero link key.
    make_set(payload, 0, 0x00, P256_G);
    CHECK(key_slots_plan_set(&slots, 0, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_INVALID_KEY);
    CHECK(which == 0);

    // 0x04 then 64 bytes of 0x01: not on the curve.
    memset(bad_point, 0x01, sizeof bad_point);
    bad_point[0] = 0x04;
    make_set(payload, 0, 0x22, bad_point);
    CHECK(key_slots_plan_set(&slots, 0, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_INVALID_KEY);

    // Not starting 0x04.
    memcpy(bad_point, P256_G, sizeof bad_point);
    bad_point[0] = 0x02;
    make_set(payload, 0, 0x22, bad_point);
    CHECK(key_slots_plan_set(&slots, 0, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_INVALID_KEY);

    // A valid point with one coordinate byte changed: off the curve.
    memcpy(bad_point, P256_G, sizeof bad_point);
    bad_point[64] ^= 0x01;
    make_set(payload, 0, 0x22, bad_point);
    CHECK(key_slots_plan_set(&slots, 0, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_INVALID_KEY);
}

static void test_plan_set_valid(void)
{
    key_slots_t slots;
    key_slots_t before;
    key_slot_t  result;
    uint8_t     which = 0xFF;
    uint8_t     payload[KEY_SLOT_SET_SIZE];
    key_slots_init(&slots);

    // A slot with history, so counter = old + 1 shows.
    slots.slot[4].counter = 41;
    before                = slots;

    make_set(payload, 4, 0x6C, P256_G);
    CHECK(key_slots_plan_set(&slots, 2, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_DONE);
    CHECK(which == 4);
    CHECK(result.state == KEY_SLOT_IN_USE);
    CHECK(result.counter == 42);
    CHECK(result.changed_by == 2);
    CHECK(result.link_key[0] == 0x6C && result.link_key[31] == 0x6C);
    CHECK(memcmp(result.signing_key, P256_G, KEY_SLOT_PUBLIC_SIZE) == 0);
    CHECK(all_zero(result.disabled_fp, KEY_SLOT_FP_SIZE));

    // The table is unchanged until commit.
    CHECK(memcmp(&slots, &before, sizeof slots) == 0);
    CHECK(!key_slots_any_in_use(&slots));

    key_slot_t planned = result;
    key_slots_commit(&slots, which, &planned);
    CHECK(memcmp(&slots.slot[4], &result, sizeof result) == 0);
    CHECK(all_zero((const uint8_t *)&planned, sizeof planned)); // wiped
    CHECK(key_slots_any_in_use(&slots));
    CHECK(key_slots_link_key(&slots, 4) != NULL);

    // Other slots untouched.
    for (int i = 0; i < KEY_SLOTS; i++) {
        if (i != 4) {
            CHECK(memcmp(&slots.slot[i], &before.slot[i], sizeof slots.slot[i]) == 0);
        }
    }

    // Replacing a slot in use bumps the counter again; USB is recorded.
    make_set(payload, 4, 0x6D, P256_G);
    CHECK(key_slots_plan_set(&slots, KEY_SLOT_BY_USB, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_DONE);
    CHECK(result.counter == 43);
    CHECK(result.changed_by == KEY_SLOT_BY_USB);

    // Commit with a slot over 7 does nothing.
    before = slots;
    key_slots_commit(&slots, KEY_SLOTS, &result);
    CHECK(memcmp(&slots, &before, sizeof slots) == 0);
}

static void test_disabled_slot_set(void)
{
    key_slots_t slots;
    key_slot_t  result;
    uint8_t     which;
    uint8_t     payload[KEY_SLOT_SET_SIZE];
    key_slots_init(&slots);

    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 1, 0x10) == KEY_SLOT_DONE);
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 2, 0x20) == KEY_SLOT_DONE);
    CHECK(disable_slot(&slots, 2, 1) == KEY_SLOT_DONE);
    CHECK(slots.slot[1].state == KEY_SLOT_DISABLED);

    // The key it was disabled with.
    make_set(payload, 1, 0x10, P256_G);
    CHECK(key_slots_plan_set(&slots, 2, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_SAME_KEY);
    CHECK(which == 1);

    // A different key.
    make_set(payload, 1, 0x11, P256_G);
    CHECK(key_slots_plan_set(&slots, 2, payload, sizeof payload, &result, &which) ==
          KEY_SLOT_DONE);
    CHECK(result.state == KEY_SLOT_IN_USE);
    CHECK(result.counter == slots.slot[1].counter + 1);
}

static void test_plan_disable_malformed(void)
{
    key_slots_t slots;
    key_slot_t  result;
    uint8_t     which;
    uint8_t     payload[2] = {1, 0};
    key_slots_init(&slots);
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 1, 0x10) == KEY_SLOT_DONE);

    which = 0xFF;
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, payload, 2, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == 1);
    which      = 0xFF;
    payload[0] = KEY_SLOTS;
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, payload, 1, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == KEY_SLOTS);
    which = 0xEE;
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, payload, 0, &result, &which) ==
          KEY_SLOT_MALFORMED);
    CHECK(which == 0xEE);
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, NULL, 1, &result, &which) ==
          KEY_SLOT_MALFORMED);
}

static void test_plan_disable_rules(void)
{
    key_slots_t slots;
    key_slot_t  result;
    uint8_t     which;
    uint8_t     slot;
    key_slots_init(&slots);

    // Empty slot.
    slot = 0;
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, &slot, 1, &result, &which) ==
          KEY_SLOT_NOT_IN_USE);
    CHECK(which == 0);

    // The only slot in use: refused over Wi-Fi, allowed over USB.
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 3, 0x30) == KEY_SLOT_DONE);
    slot = 3;
    for (uint8_t by = 0; by < KEY_SLOTS; by++) {
        CHECK(key_slots_plan_disable(&slots, by, &slot, 1, &result, &which) ==
              KEY_SLOT_LAST_IN_USE);
    }
    CHECK(key_slots_plan_disable(&slots, KEY_SLOT_BY_USB, &slot, 1, &result, &which) ==
          KEY_SLOT_DONE);

    // Two in use: Wi-Fi may disable one.
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 5, 0x50) == KEY_SLOT_DONE);
    uint8_t old_fp[KEY_SLOT_FP_SIZE];
    key_slots_fingerprint(slots.slot[3].link_key, KEY_SLOT_KEY_SIZE, old_fp);
    uint32_t old_counter = slots.slot[3].counter;
    CHECK(key_slots_plan_disable(&slots, 5, &slot, 1, &result, &which) == KEY_SLOT_DONE);
    CHECK(which == 3);
    CHECK(result.state == KEY_SLOT_DISABLED);
    CHECK(result.counter == old_counter + 1);
    CHECK(result.changed_by == 5);
    CHECK(memcmp(result.disabled_fp, old_fp, KEY_SLOT_FP_SIZE) == 0);
    CHECK(all_zero(result.link_key, sizeof result.link_key));
    CHECK(all_zero(result.signing_key, sizeof result.signing_key));
    // Not applied until commit.
    CHECK(slots.slot[3].state == KEY_SLOT_IN_USE);
    key_slots_commit(&slots, which, &result);
    CHECK(slots.slot[3].state == KEY_SLOT_DISABLED);
    CHECK(key_slots_link_key(&slots, 3) == NULL);

    // Disabled now: not in use. The remaining one is the last.
    CHECK(key_slots_plan_disable(&slots, 5, &slot, 1, &result, &which) == KEY_SLOT_NOT_IN_USE);
    slot = 5;
    CHECK(key_slots_plan_disable(&slots, 5, &slot, 1, &result, &which) == KEY_SLOT_LAST_IN_USE);
}

static void test_report(void)
{
    key_slots_t slots;
    uint8_t     report[KEY_SLOTS_REPORT_SIZE];
    uint8_t     fp[KEY_SLOT_FP_SIZE];
    key_slots_init(&slots);
    CHECK(sizeof report == 1 + KEY_SLOTS * 22);
    CHECK(KEY_SLOT_REPORT_ENTRY == 22);

    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 1, 0x10) == KEY_SLOT_DONE);
    CHECK(set_slot(&slots, 1, 2, 0x20) == KEY_SLOT_DONE);
    CHECK(set_slot(&slots, 1, 2, 0x21) == KEY_SLOT_DONE); // counter 2
    CHECK(disable_slot(&slots, 2, 1) == KEY_SLOT_DONE);
    // Slot 1: disabled, counter 2, by 2. Slot 2: in use, counter 2, by 1.

    memset(report, 0xEE, sizeof report);
    key_slots_report(&slots, 2, report);
    CHECK(report[0] == 2);

    // Empty slot 0.
    const uint8_t *e = report + 1 + 0 * KEY_SLOT_REPORT_ENTRY;
    CHECK(e[0] == KEY_SLOT_EMPTY);
    CHECK(e[1] == 0 && e[2] == 0 && e[3] == 0 && e[4] == 0);
    CHECK(e[5] == 0);
    CHECK(all_zero(e + 6, 16));

    // Disabled slot 1: disabled_fp then 8 zero bytes.
    e = report + 1 + 1 * KEY_SLOT_REPORT_ENTRY;
    CHECK(e[0] == KEY_SLOT_DISABLED);
    CHECK(e[1] == 2 && e[2] == 0 && e[3] == 0 && e[4] == 0);
    CHECK(e[5] == 2);
    CHECK(memcmp(e + 6, slots.slot[1].disabled_fp, KEY_SLOT_FP_SIZE) == 0);
    CHECK(all_zero(e + 14, 8));

    // In use slot 2.
    e = report + 1 + 2 * KEY_SLOT_REPORT_ENTRY;
    CHECK(e[0] == KEY_SLOT_IN_USE);
    CHECK(e[1] == 2 && e[2] == 0 && e[3] == 0 && e[4] == 0);
    CHECK(e[5] == 1);
    key_slots_fingerprint(slots.slot[2].link_key, KEY_SLOT_KEY_SIZE, fp);
    CHECK(memcmp(e + 6, fp, KEY_SLOT_FP_SIZE) == 0);
    key_slots_fingerprint(slots.slot[2].signing_key, KEY_SLOT_PUBLIC_SIZE, fp);
    CHECK(memcmp(e + 14, fp, KEY_SLOT_FP_SIZE) == 0);
    CHECK(!all_zero(e + 6, 16));

    // Counter is little-endian, and USB as the link slot.
    slots.slot[7].state   = KEY_SLOT_DISABLED;
    slots.slot[7].counter = 0x0A0B0C0D;
    key_slots_report(&slots, KEY_SLOT_BY_USB, report);
    CHECK(report[0] == KEY_SLOT_BY_USB);
    e = report + 1 + 7 * KEY_SLOT_REPORT_ENTRY;
    CHECK(e[1] == 0x0D && e[2] == 0x0C && e[3] == 0x0B && e[4] == 0x0A);
}

static void test_never_used_until_a_slot_is_set(void)
{
    key_slots_t slots;
    key_slots_init(&slots);
    CHECK(key_slots_never_used(&slots));
    CHECK(set_slot(&slots, KEY_SLOT_BY_USB, 0, 0x11) == KEY_SLOT_DONE);
    CHECK(!key_slots_never_used(&slots));
    // Disabled: none in use, but a slot was used.
    CHECK(disable_slot(&slots, KEY_SLOT_BY_USB, 0) == KEY_SLOT_DONE);
    CHECK(!key_slots_any_in_use(&slots));
    CHECK(!key_slots_never_used(&slots));
}

static void test_fingerprint(void)
{
    uint8_t fp[KEY_SLOT_FP_SIZE];
    key_slots_fingerprint((const uint8_t *)"abc", 3, fp);
    const uint8_t expected[KEY_SLOT_FP_SIZE] = {0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea};
    CHECK(memcmp(fp, expected, sizeof fp) == 0);
}

// =============================================================================
// Main
// =============================================================================

int main(void)
{
    RUN_TEST(test_init);
    RUN_TEST(test_wipe);
    RUN_TEST(test_accessors);
    RUN_TEST(test_encode_decode);
    RUN_TEST(test_decode_refuses);
    RUN_TEST(test_plan_set_malformed);
    RUN_TEST(test_plan_set_invalid_keys);
    RUN_TEST(test_plan_set_valid);
    RUN_TEST(test_disabled_slot_set);
    RUN_TEST(test_plan_disable_malformed);
    RUN_TEST(test_plan_disable_rules);
    RUN_TEST(test_report);
    RUN_TEST(test_never_used_until_a_slot_is_set);
    RUN_TEST(test_fingerprint);
    return test_harness_summary();
}
