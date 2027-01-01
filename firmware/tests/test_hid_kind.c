/*
 * Unit tests for hid_kind, against the shared vectors in
 * protocol/hid-kind-vectors.txt (path in HID_KIND_VECTORS_PATH, set by
 * CMake). The service's Rust tests read the same vectors.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "hid_kind.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

static size_t from_hex(const char *hex, uint8_t *out, size_t out_size)
{
    if (strcmp(hex, "-") == 0) {
        return 0;
    }
    size_t length = strlen(hex) / 2;
    if (length > out_size) {
        printf("  vector too long\n");
        exit(1);
    }
    for (size_t i = 0; i < length; i++) {
        unsigned value = 0;
        if (sscanf(&hex[2 * i], "%2x", &value) != 1) {
            printf("  bad hex\n");
            exit(1);
        }
        out[i] = (uint8_t)value;
    }
    return length;
}

static hid_kind_t kind_named(const char *name)
{
    static const hid_kind_t kinds[] = {HID_KIND_UNKNOWN, HID_KIND_MOUSE, HID_KIND_KEYBOARD,
                                       HID_KIND_CONTROLLER, HID_KIND_OTHER,
                                       HID_KIND_AUDIO};
    for (size_t i = 0; i < sizeof kinds / sizeof kinds[0]; i++) {
        if (strcmp(hid_kind_name(kinds[i]), name) == 0) {
            return kinds[i];
        }
    }
    printf("  unknown kind %s\n", name);
    exit(1);
}

static uint8_t choice_named(const char *name)
{
    if (strcmp(name, "always") == 0) {
        return HID_KIND_ALWAYS;
    }
    if (strcmp(name, "never") == 0) {
        return HID_KIND_NEVER;
    }
    return HID_KIND_FOLLOW;
}

// =============================================================================
// Tests
// =============================================================================

static void test_vectors(void)
{
    FILE *file = fopen(HID_KIND_VECTORS_PATH, "r");
    if (file == NULL) {
        printf("  can't open %s\n", HID_KIND_VECTORS_PATH);
        CHECK(false);
        return;
    }
    char line[1024];
    int  kinds = 0, moves = 0;
    while (fgets(line, sizeof line, file) != NULL) {
        char     what[16], name[64], expected[16], hex[600], choice[16], answer[8];
        unsigned source = 0, vendor = 0, bits = 0;
        uint8_t  descriptor[300];
        if (line[0] == '#' || sscanf(line, "%15s", what) != 1) {
            continue;
        }
        if (strcmp(what, "kind") == 0) {
            CHECK(sscanf(line, "%*s %63s %15s %u %x %599s", name, expected, &source, &vendor,
                         hex) == 5);
            size_t     length = from_hex(hex, descriptor, sizeof descriptor);
            hid_kind_t got    = hid_kind_classify(length > 0 ? descriptor : NULL, length,
                                                  (uint8_t)source, (uint16_t)vendor);
            if (got != kind_named(expected)) {
                printf("  %s: got %s, expected %s\n", name, hid_kind_name(got), expected);
            }
            CHECK(got == kind_named(expected));
            kinds++;
        } else if (strcmp(what, "move") == 0) {
            CHECK(sscanf(line, "%*s %63s %15s %x %15s %7s", name, expected, &bits, choice,
                         answer) == 5);
            bool got = hid_kind_may_move(kind_named(expected), (uint8_t)bits, choice_named(choice));
            if (got != (strcmp(answer, "yes") == 0)) {
                printf("  %s: got %s\n", name, got ? "yes" : "no");
            }
            CHECK(got == (strcmp(answer, "yes") == 0));
            moves++;
        }
    }
    fclose(file);
    printf("  %d kind vectors, %d move vectors\n", kinds, moves);
    CHECK(kinds >= 25);
    CHECK(moves >= 10);
}

// Every prefix of a real descriptor is read without going past its end (the
// sanitizers or a crash would say so) and gives some kind.
static void test_every_cut(void)
{
    static const uint8_t pad[] = {0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xFE, 0x02,
                                  0x10, 0xAA, 0xBB, 0x0B, 0x05, 0x00, 0x01, 0x00,
                                  0x27, 0xFF, 0xFF, 0x00, 0x00, 0x81, 0x02, 0xC0};
    uint8_t              copy[sizeof pad];
    for (size_t length = 0; length <= sizeof pad; length++) {
        memcpy(copy, pad, length);
        hid_kind_t kind = hid_kind_classify(copy, length, 0, 0);
        CHECK(kind == (length >= 6 ? HID_KIND_CONTROLLER : HID_KIND_OTHER));
    }
}

static void test_bits_and_names(void)
{
    CHECK(hid_kind_bit(HID_KIND_UNKNOWN) == 0);
    CHECK(hid_kind_bit(HID_KIND_MOUSE) == 0x01);
    CHECK(hid_kind_bit(HID_KIND_KEYBOARD) == 0x02);
    CHECK(hid_kind_bit(HID_KIND_CONTROLLER) == 0x04);
    CHECK(hid_kind_bit(HID_KIND_OTHER) == 0x08);
    CHECK_STR(hid_kind_name((hid_kind_t)9), "unknown");
    // A choice the node doesn't know follows the kind's switch.
    CHECK(hid_kind_may_move(HID_KIND_MOUSE, HID_KIND_ALL, 7));
    CHECK(!hid_kind_may_move(HID_KIND_MOUSE, 0, 7));
}

// Deeper Pushes than are kept don't upset the page.
static void test_deep_push(void)
{
    static const uint8_t deep[] = {0x05, 0x01, 0xA4, 0xA4, 0xA4, 0xA4, 0xA4, 0xA4, 0x05, 0x0C, 0xB4,
                                   0xB4, 0xB4, 0xB4, 0xB4, 0xB4, 0x09, 0x06, 0xA1, 0x01, 0xC0};
    CHECK(hid_kind_classify(deep, sizeof deep, 0, 0) == HID_KIND_KEYBOARD);
    // More Pops than Pushes: ignored.
    static const uint8_t pops[] = {0x05, 0x01, 0xB4, 0xB4, 0x09, 0x02, 0xA1, 0x01, 0xC0};
    CHECK(hid_kind_classify(pops, sizeof pops, 0, 0) == HID_KIND_MOUSE);
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    RUN_TEST(test_vectors);
    RUN_TEST(test_every_cut);
    RUN_TEST(test_bits_and_names);
    RUN_TEST(test_deep_push);
    return test_harness_summary();
}
