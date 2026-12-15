/*
 * Unit tests for bond_text: the identity/bond line format typed into the
 * serial console, so parsing must reject anything malformed.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#include "bond_text.h"
#include "test_harness.h"

// =============================================================================
// Fixtures
// =============================================================================

static const char IDENTITY_LINE[] =
    "id 28:CD:C1:00:00:A1 000102030405060708090A0B0C0D0E0F F0E0D0C0B0A090807060504030201000";

static const char CLASSIC_LINE[] = "lk 01:02:03:04:05:06 8 00112233445566778899AABBCCDDEEFF";

static const char LE_LINE[] = "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 65535 "
                              "0102030405060708 FFEEDDCCBBAA99887766554433221100 16 1 0 1";

static bond_record_t parse_ok(const char *line)
{
    bond_record_t record;
    memset(&record, 0xA5, sizeof record);
    CHECK(bond_text_parse(line, &record));
    return record;
}

static void check_round_trip(const char *line)
{
    bond_record_t record = parse_ok(line);
    char          out[BOND_TEXT_MAX_LINE];
    CHECK(bond_text_format(&record, out, sizeof out) == strlen(line));
    CHECK_STR(out, line);
}

// =============================================================================
// Tests: valid records
// =============================================================================

static void identity_round_trips(void)
{
    check_round_trip(IDENTITY_LINE);
    bond_record_t record = parse_ok(IDENTITY_LINE);
    CHECK(record.kind == BOND_RECORD_IDENTITY);
    CHECK(record.as.identity.address[0] == 0x28);
    CHECK(record.as.identity.address[5] == 0xA1);
    CHECK(record.as.identity.ir[15] == 0x0F);
    CHECK(record.as.identity.er[0] == 0xF0);
}

static void classic_round_trips(void)
{
    check_round_trip(CLASSIC_LINE);
    bond_record_t record = parse_ok(CLASSIC_LINE);
    CHECK(record.kind == BOND_RECORD_CLASSIC);
    CHECK(record.as.classic.key_type == 8);
    CHECK(record.as.classic.link_key[15] == 0xFF);
}

static void le_round_trips(void)
{
    check_round_trip(LE_LINE);
    bond_record_t record = parse_ok(LE_LINE);
    CHECK(record.kind == BOND_RECORD_LE);
    CHECK(record.as.le.address_type == 1);
    CHECK(record.as.le.ediv == 65535);
    CHECK(record.as.le.rand[7] == 0x08);
    CHECK(record.as.le.key_size == 16);
    CHECK(record.as.le.authenticated);
    CHECK(!record.as.le.authorized);
    CHECK(record.as.le.secure_connection);
}

static void lowercase_hex_and_extra_spaces_are_accepted(void)
{
    bond_record_t record =
        parse_ok("  lk  01:02:03:04:05:0a\t3   00112233445566778899aabbccddeeff \r\n");
    CHECK(record.as.classic.address[5] == 0x0A);
    CHECK(record.as.classic.link_key[10] == 0xAA);
}

// =============================================================================
// Tests: rejected input
// =============================================================================

static void malformed_lines_are_rejected(void)
{
    static const char *const bad[] = {
        "",
        "   ",
        "xx 01:02:03:04:05:06 1 00112233445566778899AABBCCDDEEFF",
        // wrong field counts
        "lk 01:02:03:04:05:06 1",
        "lk 01:02:03:04:05:06 1 00112233445566778899AABBCCDDEEFF extra",
        "id 28:CD:C1:00:00:A1 000102030405060708090A0B0C0D0E0F",
        // addresses
        "lk 01:02:03:04:05 1 00112233445566778899AABBCCDDEEFF",
        "lk 01-02-03-04-05-06 1 00112233445566778899AABBCCDDEEFF",
        "lk 01:02:03:04:05:0G 1 00112233445566778899AABBCCDDEEFF",
        // keys: short, long, non-hex
        "lk 01:02:03:04:05:06 1 00112233445566778899AABBCCDDEE",
        "lk 01:02:03:04:05:06 1 00112233445566778899AABBCCDDEEFF00",
        "lk 01:02:03:04:05:06 1 00112233445566778899AABBCCDDEEFZ",
        // numbers out of range or malformed
        "lk 01:02:03:04:05:06 9 00112233445566778899AABBCCDDEEFF",
        "lk 01:02:03:04:05:06 -1 00112233445566778899AABBCCDDEEFF",
        "lk 01:02:03:04:05:06 +1 00112233445566778899AABBCCDDEEFF",
        "lk 01:02:03:04:05:06 99999999999 00112233445566778899AABBCCDDEEFF",
    };
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        bond_record_t record;
        bool          parsed = bond_text_parse(bad[i], &record);
        CHECK(!parsed);
        if (parsed) {
            printf("    accepted: \"%s\"\n", bad[i]);
        }
    }
}

static void le_field_ranges_are_enforced(void)
{
    static const char *const bad[] = {
        // address type 2
        "le 2 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 1 0102030405060708 "
        "FFEEDDCCBBAA99887766554433221100 16 1 0 1",
        // ediv 65536
        "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 65536 0102030405060708 "
        "FFEEDDCCBBAA99887766554433221100 16 1 0 1",
        // key size 6 and 17
        "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 1 0102030405060708 "
        "FFEEDDCCBBAA99887766554433221100 6 1 0 1",
        "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 1 0102030405060708 "
        "FFEEDDCCBBAA99887766554433221100 17 1 0 1",
        // flag 5: a digit larger than the flag's maximum
        "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 1 0102030405060708 "
        "FFEEDDCCBBAA99887766554433221100 16 5 0 1",
        // rand too short
        "le 1 C0:11:22:33:44:55 0F0E0D0C0B0A09080706050403020100 1 01020304050607 "
        "FFEEDDCCBBAA99887766554433221100 16 1 0 1",
    };
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        bond_record_t record;
        CHECK(!bond_text_parse(bad[i], &record));
    }
}

static void overlong_line_is_rejected(void)
{
    char line[BOND_TEXT_MAX_LINE + 10];
    memset(line, ' ', sizeof line - 1);
    line[sizeof line - 1] = '\0';
    memcpy(line, CLASSIC_LINE, strlen(CLASSIC_LINE));
    bond_record_t record;
    CHECK(!bond_text_parse(line, &record));
}

// =============================================================================
// Tests: formatting limits
// =============================================================================

static void format_fails_cleanly_when_buffer_is_small(void)
{
    bond_record_t record = parse_ok(CLASSIC_LINE);
    char          out[20];
    memset(out, 'x', sizeof out);
    CHECK(bond_text_format(&record, out, sizeof out) == 0);
    CHECK(out[0] == '\0');

    char exact[sizeof CLASSIC_LINE];
    CHECK(bond_text_format(&record, exact, sizeof exact) == strlen(CLASSIC_LINE));
    CHECK(bond_text_format(&record, exact, sizeof exact - 1) == 0);
}

static void address_parser_is_strict(void)
{
    uint8_t address[BOND_TEXT_ADDRESS_LEN];
    CHECK(bond_text_parse_address("28:CD:C1:00:00:A1", address));
    CHECK(address[2] == 0xC1);
    CHECK(!bond_text_parse_address("28:CD:C1:00:00:A1 ", address));
    CHECK(!bond_text_parse_address("28:CD:C1:00:00", address));
    CHECK(!bond_text_parse_address("28CDC10000A1", address));
    CHECK(!bond_text_parse_address("28:CD:C1:00:00:A", address));
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    RUN_TEST(identity_round_trips);
    RUN_TEST(classic_round_trips);
    RUN_TEST(le_round_trips);
    RUN_TEST(lowercase_hex_and_extra_spaces_are_accepted);
    RUN_TEST(malformed_lines_are_rejected);
    RUN_TEST(le_field_ranges_are_enforced);
    RUN_TEST(overlong_line_is_rejected);
    RUN_TEST(format_fails_cleanly_when_buffer_is_small);
    RUN_TEST(address_parser_is_strict);
    return test_harness_summary();
}
