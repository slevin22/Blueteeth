/*
 * Text form of identity and bond records, for copying them between nodes by
 * hand over the serial console (plan §7, M1). One record per line:
 *
 *   id <addr> <ir> <er>
 *   lk <addr> <key_type> <link_key>
 *   le <addr_type> <addr> <irk> <ediv> <rand> <ltk> <key_size> <auth> <authz> <sc>
 *
 * Addresses are AA:BB:CC:DD:EE:FF in array order (as BTstack prints them),
 * keys are hex in array order, numbers are decimal.
 *
 * Pure module: no SDK headers, so it also builds on the host for unit tests.
 * Parsed text comes from the serial console and is untrusted: every field is
 * length- and range-checked.
 */

#ifndef BOND_TEXT_H
#define BOND_TEXT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    BOND_TEXT_ADDRESS_LEN = 6,
    BOND_TEXT_KEY_LEN     = 16,
    BOND_TEXT_RAND_LEN    = 8,

    // Longest formatted line ("le ..." record) plus the terminating NUL.
    BOND_TEXT_MAX_LINE = 160,

    // Highest link_key_type_t value (Core 5.3, Vol 4, Part E, 7.7.24).
    BOND_TEXT_MAX_LINK_KEY_TYPE = 8,

    // LE encryption key size range (Core 5.3, Vol 3, Part H, 2.3.4).
    BOND_TEXT_MIN_KEY_SIZE = 7,
    BOND_TEXT_MAX_KEY_SIZE = 16,

    // LE address types we store: public or random (Core 5.3, Vol 6, Part B, 1.3).
    BOND_TEXT_MAX_LE_ADDRESS_TYPE = 1,
};

// =============================================================================
// Types
// =============================================================================

typedef enum {
    BOND_RECORD_IDENTITY,
    BOND_RECORD_CLASSIC,
    BOND_RECORD_LE,
} bond_record_kind_t;

// The node identity every node shares (plan §3.1).
typedef struct {
    uint8_t address[BOND_TEXT_ADDRESS_LEN];
    uint8_t ir[BOND_TEXT_KEY_LEN];
    uint8_t er[BOND_TEXT_KEY_LEN];
} bond_identity_t;

// A Classic link key.
typedef struct {
    uint8_t address[BOND_TEXT_ADDRESS_LEN];
    uint8_t key_type;
    uint8_t link_key[BOND_TEXT_KEY_LEN];
} bond_classic_t;

// An LE device database entry with its encryption information.
typedef struct {
    uint8_t  address_type;
    uint8_t  address[BOND_TEXT_ADDRESS_LEN];
    uint8_t  irk[BOND_TEXT_KEY_LEN];
    uint16_t ediv;
    uint8_t  rand[BOND_TEXT_RAND_LEN];
    uint8_t  ltk[BOND_TEXT_KEY_LEN];
    uint8_t  key_size;
    bool     authenticated;
    bool     authorized;
    bool     secure_connection;
} bond_le_t;

typedef struct {
    bond_record_kind_t kind;
    union {
        bond_identity_t identity;
        bond_classic_t  classic;
        bond_le_t       le;
    } as;
} bond_record_t;

// =============================================================================
// Public API
// =============================================================================

/*
 * Formats `record` as one line, without a newline. Returns the length
 * written, or 0 if `out_size` is too small (out is then an empty string,
 * if out_size > 0).
 */
size_t bond_text_format(const bond_record_t *record, char *out, size_t out_size);

/*
 * Parses one line (leading/trailing spaces and a trailing CR/LF allowed).
 * Returns false, leaving `record` unspecified, on any malformed or
 * out-of-range field, a wrong field count, or a line longer than
 * BOND_TEXT_MAX_LINE.
 */
bool bond_text_parse(const char *line, bond_record_t *record);

/*
 * Parses an address "AA:BB:CC:DD:EE:FF" (exactly; no surrounding text).
 * Shared with the console's `pair` command.
 */
bool bond_text_parse_address(const char *text, uint8_t address[BOND_TEXT_ADDRESS_LEN]);

#endif // BOND_TEXT_H
