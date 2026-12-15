/*
 * Text form of identity and bond records. See bond_text.h for the format.
 */

// =============================================================================
// Includes
// =============================================================================

#include "bond_text.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    // Most tokens any record has ("le" record: tag + 10 fields), plus one so
    // a surplus token is detected rather than silently ignored.
    BOND_TEXT_MAX_TOKENS = 12,

    BOND_TEXT_ADDRESS_TEXT_LEN = 17, // "AA:BB:CC:DD:EE:FF"

    BOND_TEXT_IDENTITY_TOKENS = 4,
    BOND_TEXT_CLASSIC_TOKENS  = 4,
    BOND_TEXT_LE_TOKENS       = 11,
};

static const char BOND_TEXT_HEX_DIGITS[] = "0123456789ABCDEF";

// =============================================================================
// Helpers: parsing
// =============================================================================

static int bond_text_hex_value(char c)
{
    if (c >= '0' && c <= '9') {
        return c - '0';
    }
    if (c >= 'a' && c <= 'f') {
        return c - 'a' + 10;
    }
    if (c >= 'A' && c <= 'F') {
        return c - 'A' + 10;
    }
    return -1;
}

static bool bond_text_parse_hex_byte(const char *text, uint8_t *out)
{
    int high = bond_text_hex_value(text[0]);
    int low  = (high < 0) ? -1 : bond_text_hex_value(text[1]);
    if (low < 0) {
        return false;
    }
    *out = (uint8_t)((high << 4) | low);
    return true;
}

// Exactly 2 * len hex digits.
static bool bond_text_parse_hex(const char *text, uint8_t *out, size_t len)
{
    if (strlen(text) != 2 * len) {
        return false;
    }
    for (size_t i = 0; i < len; i++) {
        if (!bond_text_parse_hex_byte(&text[2 * i], &out[i])) {
            return false;
        }
    }
    return true;
}

// Decimal, no sign, no leading '+', value <= max.
static bool bond_text_parse_uint(const char *text, uint32_t max, uint32_t *out)
{
    if (*text == '\0') {
        return false;
    }
    uint32_t value = 0;
    for (const char *p = text; *p != '\0'; p++) {
        if (*p < '0' || *p > '9') {
            return false;
        }
        uint32_t digit = (uint32_t)(*p - '0');
        if (digit > max || value > (max - digit) / 10) {
            return false;
        }
        value = value * 10 + digit;
    }
    *out = value;
    return true;
}

static bool bond_text_parse_flag(const char *text, bool *out)
{
    uint32_t value;
    if (!bond_text_parse_uint(text, 1, &value)) {
        return false;
    }
    *out = (value == 1);
    return true;
}

static bool bond_text_is_space(char c)
{
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

// Splits `buffer` in place. Returns the token count, or -1 if there are more
// than BOND_TEXT_MAX_TOKENS.
static int bond_text_tokenize(char *buffer, char *tokens[BOND_TEXT_MAX_TOKENS])
{
    int   count = 0;
    char *p     = buffer;
    while (*p != '\0') {
        while (bond_text_is_space(*p)) {
            *p++ = '\0';
        }
        if (*p == '\0') {
            break;
        }
        if (count == BOND_TEXT_MAX_TOKENS) {
            return -1;
        }
        tokens[count++] = p;
        while (*p != '\0' && !bond_text_is_space(*p)) {
            p++;
        }
    }
    return count;
}

static bool bond_text_parse_identity(char *tokens[], int count, bond_identity_t *out)
{
    return count == BOND_TEXT_IDENTITY_TOKENS && bond_text_parse_address(tokens[1], out->address) &&
           bond_text_parse_hex(tokens[2], out->ir, BOND_TEXT_KEY_LEN) &&
           bond_text_parse_hex(tokens[3], out->er, BOND_TEXT_KEY_LEN);
}

static bool bond_text_parse_classic(char *tokens[], int count, bond_classic_t *out)
{
    uint32_t key_type;
    if (count != BOND_TEXT_CLASSIC_TOKENS || !bond_text_parse_address(tokens[1], out->address) ||
        !bond_text_parse_uint(tokens[2], BOND_TEXT_MAX_LINK_KEY_TYPE, &key_type) ||
        !bond_text_parse_hex(tokens[3], out->link_key, BOND_TEXT_KEY_LEN)) {
        return false;
    }
    out->key_type = (uint8_t)key_type;
    return true;
}

static bool bond_text_parse_le(char *tokens[], int count, bond_le_t *out)
{
    uint32_t address_type;
    uint32_t ediv;
    uint32_t key_size;
    if (count != BOND_TEXT_LE_TOKENS ||
        !bond_text_parse_uint(tokens[1], BOND_TEXT_MAX_LE_ADDRESS_TYPE, &address_type) ||
        !bond_text_parse_address(tokens[2], out->address) ||
        !bond_text_parse_hex(tokens[3], out->irk, BOND_TEXT_KEY_LEN) ||
        !bond_text_parse_uint(tokens[4], UINT16_MAX, &ediv) ||
        !bond_text_parse_hex(tokens[5], out->rand, BOND_TEXT_RAND_LEN) ||
        !bond_text_parse_hex(tokens[6], out->ltk, BOND_TEXT_KEY_LEN) ||
        !bond_text_parse_uint(tokens[7], BOND_TEXT_MAX_KEY_SIZE, &key_size) ||
        key_size < BOND_TEXT_MIN_KEY_SIZE ||
        !bond_text_parse_flag(tokens[8], &out->authenticated) ||
        !bond_text_parse_flag(tokens[9], &out->authorized) ||
        !bond_text_parse_flag(tokens[10], &out->secure_connection)) {
        return false;
    }
    out->address_type = (uint8_t)address_type;
    out->ediv         = (uint16_t)ediv;
    out->key_size     = (uint8_t)key_size;
    return true;
}

// =============================================================================
// Helpers: formatting
// =============================================================================

// Appends to `out` without ever writing past `out_size`. A failed append
// leaves `*used` past `out_size`, so the final length check catches it.
typedef struct {
    char  *out;
    size_t size;
    size_t used;
} bond_text_writer_t;

static void bond_text_put_char(bond_text_writer_t *w, char c)
{
    if (w->used + 1 < w->size) {
        w->out[w->used] = c;
    }
    w->used++;
}

static void bond_text_put_string(bond_text_writer_t *w, const char *s)
{
    while (*s != '\0') {
        bond_text_put_char(w, *s++);
    }
}

static void bond_text_put_hex(bond_text_writer_t *w, const uint8_t *bytes, size_t len,
                              char separator)
{
    for (size_t i = 0; i < len; i++) {
        if (i > 0 && separator != '\0') {
            bond_text_put_char(w, separator);
        }
        bond_text_put_char(w, BOND_TEXT_HEX_DIGITS[bytes[i] >> 4]);
        bond_text_put_char(w, BOND_TEXT_HEX_DIGITS[bytes[i] & 0x0F]);
    }
}

static void bond_text_put_uint(bond_text_writer_t *w, uint32_t value)
{
    char   digits[10];
    size_t count = 0;
    do {
        digits[count++] = (char)('0' + value % 10);
        value /= 10;
    } while (value != 0);
    while (count > 0) {
        bond_text_put_char(w, digits[--count]);
    }
}

static void bond_text_put_field_hex(bond_text_writer_t *w, const uint8_t *bytes, size_t len)
{
    bond_text_put_char(w, ' ');
    bond_text_put_hex(w, bytes, len, '\0');
}

static void bond_text_put_field_address(bond_text_writer_t *w, const uint8_t *address)
{
    bond_text_put_char(w, ' ');
    bond_text_put_hex(w, address, BOND_TEXT_ADDRESS_LEN, ':');
}

static void bond_text_put_field_uint(bond_text_writer_t *w, uint32_t value)
{
    bond_text_put_char(w, ' ');
    bond_text_put_uint(w, value);
}

// =============================================================================
// Public API
// =============================================================================

bool bond_text_parse_address(const char *text, uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    if (strlen(text) != BOND_TEXT_ADDRESS_TEXT_LEN) {
        return false;
    }
    for (size_t i = 0; i < BOND_TEXT_ADDRESS_LEN; i++) {
        const char *pair = &text[3 * i];
        if (i > 0 && pair[-1] != ':') {
            return false;
        }
        if (!bond_text_parse_hex_byte(pair, &address[i])) {
            return false;
        }
    }
    return true;
}

bool bond_text_parse(const char *line, bond_record_t *record)
{
    char   buffer[BOND_TEXT_MAX_LINE];
    size_t length = strlen(line);
    if (length >= sizeof buffer) {
        return false;
    }
    memcpy(buffer, line, length + 1);

    char *tokens[BOND_TEXT_MAX_TOKENS];
    int   count = bond_text_tokenize(buffer, tokens);
    if (count < 1) {
        return false;
    }

    if (strcmp(tokens[0], "id") == 0) {
        record->kind = BOND_RECORD_IDENTITY;
        return bond_text_parse_identity(tokens, count, &record->as.identity);
    }
    if (strcmp(tokens[0], "lk") == 0) {
        record->kind = BOND_RECORD_CLASSIC;
        return bond_text_parse_classic(tokens, count, &record->as.classic);
    }
    if (strcmp(tokens[0], "le") == 0) {
        record->kind = BOND_RECORD_LE;
        return bond_text_parse_le(tokens, count, &record->as.le);
    }
    return false;
}

size_t bond_text_format(const bond_record_t *record, char *out, size_t out_size)
{
    bond_text_writer_t w = {.out = out, .size = out_size, .used = 0};

    switch (record->kind) {
    case BOND_RECORD_IDENTITY: {
        const bond_identity_t *id = &record->as.identity;
        bond_text_put_string(&w, "id");
        bond_text_put_field_address(&w, id->address);
        bond_text_put_field_hex(&w, id->ir, BOND_TEXT_KEY_LEN);
        bond_text_put_field_hex(&w, id->er, BOND_TEXT_KEY_LEN);
        break;
    }
    case BOND_RECORD_CLASSIC: {
        const bond_classic_t *lk = &record->as.classic;
        bond_text_put_string(&w, "lk");
        bond_text_put_field_address(&w, lk->address);
        bond_text_put_field_uint(&w, lk->key_type);
        bond_text_put_field_hex(&w, lk->link_key, BOND_TEXT_KEY_LEN);
        break;
    }
    case BOND_RECORD_LE: {
        const bond_le_t *le = &record->as.le;
        bond_text_put_string(&w, "le");
        bond_text_put_field_uint(&w, le->address_type);
        bond_text_put_field_address(&w, le->address);
        bond_text_put_field_hex(&w, le->irk, BOND_TEXT_KEY_LEN);
        bond_text_put_field_uint(&w, le->ediv);
        bond_text_put_field_hex(&w, le->rand, BOND_TEXT_RAND_LEN);
        bond_text_put_field_hex(&w, le->ltk, BOND_TEXT_KEY_LEN);
        bond_text_put_field_uint(&w, le->key_size);
        bond_text_put_field_uint(&w, le->authenticated ? 1 : 0);
        bond_text_put_field_uint(&w, le->authorized ? 1 : 0);
        bond_text_put_field_uint(&w, le->secure_connection ? 1 : 0);
        break;
    }
    default:
        w.used = out_size; // unknown kind: report failure below
        break;
    }

    if (out_size == 0) {
        return 0;
    }
    if (w.used >= out_size) {
        out[0] = '\0';
        return 0;
    }
    out[w.used] = '\0';
    return w.used;
}
