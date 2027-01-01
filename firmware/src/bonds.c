/*
 * Bond storage: list, export and import. See bonds.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "bonds.h"
#include "switch2.h"
#include "tv_node.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "identity.h"
#if BLUETEETH_ESP32
#include "mbedtls/aes.h"
#endif

// =============================================================================
// State
// =============================================================================

// The device DB's addresses, by slot, so that an advertisement from a device
// that isn't bonded (most of them) reads no flash. Read again after anything
// that may have changed them (bonds_le_changed). A bond BTstack removes by
// itself changes the count.
typedef struct {
    uint8_t   type; // BD_ADDR_TYPE_UNKNOWN: an empty slot
    bd_addr_t address;
} bonds_le_address_t;

static bonds_le_address_t bonds_le_addresses[NVM_NUM_DEVICE_DB_ENTRIES];
static int                bonds_le_addresses_count = -1; // the DB's count then; -1: read again

// =============================================================================
// Helpers
// =============================================================================

// Reads LE device DB entry `index`. False for an empty slot.
static bool bonds_le_entry(int index, bond_le_t *out)
{
    int      address_type = BD_ADDR_TYPE_UNKNOWN;
    sm_key_t irk;
    le_device_db_info(index, &address_type, out->address, irk);
    if (address_type == BD_ADDR_TYPE_UNKNOWN) {
        return false;
    }

    int key_size          = 0;
    int authenticated     = 0;
    int authorized        = 0;
    int secure_connection = 0;
    le_device_db_encryption_get(index, &out->ediv, out->rand, out->ltk, &key_size, &authenticated,
                                &authorized, &secure_connection);

    memcpy(out->irk, irk, BOND_TEXT_KEY_LEN);
    out->address_type      = (uint8_t)address_type;
    out->key_size          = (uint8_t)key_size;
    out->authenticated     = authenticated != 0;
    out->authorized        = authorized != 0;
    out->secure_connection = secure_connection != 0;
    return true;
}

// Whether slot `index` holds the bond of this address, in flash.
static bool bonds_le_slot_is(int index, uint8_t address_type,
                             const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    int       entry_type = BD_ADDR_TYPE_UNKNOWN;
    bd_addr_t entry_address;
    le_device_db_info(index, &entry_type, entry_address, NULL);
    return entry_type == (int)address_type &&
           memcmp(entry_address, address, BOND_TEXT_ADDRESS_LEN) == 0;
}

static int bonds_le_find(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    for (int index = 0; index < le_device_db_max_count(); index++) {
        if (bonds_le_slot_is(index, address_type, address)) {
            return index;
        }
    }
    return -1;
}

static void bonds_le_read_addresses(void)
{
    for (int index = 0; index < NVM_NUM_DEVICE_DB_ENTRIES; index++) {
        int type = BD_ADDR_TYPE_UNKNOWN;
        le_device_db_info(index, &type, bonds_le_addresses[index].address, NULL);
        bool box = tv_node_is_box((uint8_t)type, bonds_le_addresses[index].address);
        bonds_le_addresses[index].type = box ? BD_ADDR_TYPE_UNKNOWN : (uint8_t)type;
    }
    bonds_le_addresses_count = le_device_db_count();
}

static void bonds_le_remove(int index)
{
    le_device_db_remove(index);
    bonds_le_changed();
}

// AES-128 of one block, both most significant byte first (Core 5.3, Vol 3,
// Part H, 2.2.1). The ESP32 has no software AES in BTstack: its chip does it.
static bool bonds_aes128(const uint8_t key[BOND_TEXT_KEY_LEN], const uint8_t in[16],
                         uint8_t out[16])
{
#if BLUETEETH_ESP32
    mbedtls_aes_context aes;
    mbedtls_aes_init(&aes);
    bool ok = mbedtls_aes_setkey_enc(&aes, key, 128) == 0 &&
              mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_ENCRYPT, in, out) == 0;
    mbedtls_aes_free(&aes); // wipes its copy of the key
    return ok;
#else
    btstack_aes128_calc(key, in, out);
    return true;
#endif
}

static bool bonds_import_le(const bond_le_t *le)
{
    // Replace rather than duplicate an existing entry for the same device.
    int existing = bonds_le_find(le->address_type, le->address);
    if (existing >= 0) {
        bonds_le_remove(existing);
    }

    bd_addr_t address;
    sm_key_t  irk;
    uint8_t   rand[BOND_TEXT_RAND_LEN];
    sm_key_t  ltk;
    memcpy(address, le->address, sizeof address);
    memcpy(irk, le->irk, sizeof irk);
    memcpy(rand, le->rand, sizeof rand);
    memcpy(ltk, le->ltk, sizeof ltk);

    int index = le_device_db_add(le->address_type, address, irk);
    bonds_le_changed();
    if (index < 0) {
        return false;
    }
    le_device_db_encryption_set(index, le->ediv, rand, ltk, le->key_size, le->authenticated,
                                le->authorized, le->secure_connection);
    memset(ltk, 0, sizeof ltk);
    return true;
}

static bool bonds_import_classic(const bond_classic_t *classic)
{
    bd_addr_t  address;
    link_key_t key;
    memcpy(address, classic->address, sizeof address);
    memcpy(key, classic->link_key, sizeof key);
    gap_store_link_key_for_bd_addr(address, key, (link_key_type_t)classic->key_type);
    memset(key, 0, sizeof key);
    return true;
}

#if BLUETEETH_BOND_EXPORT
static void bonds_print_record(const bond_record_t *record)
{
    char line[BOND_TEXT_MAX_LINE];
    if (bond_text_format(record, line, sizeof line) > 0) {
        printf("%s\n", line);
    }
    memset(line, 0, sizeof line);
}
#endif

// =============================================================================
// Public API
// =============================================================================

void bonds_list(void)
{
    int count = 0;

    btstack_link_key_iterator_t iterator;
    if (gap_link_key_iterator_init(&iterator)) {
        bd_addr_t       address;
        link_key_t      key;
        link_key_type_t type;
        while (gap_link_key_iterator_get_next(&iterator, address, key, &type)) {
            printf("[bonds] classic %s, link key type %u\n", bd_addr_to_str(address),
                   (unsigned)type);
            count++;
        }
        memset(key, 0, sizeof key);
        gap_link_key_iterator_done(&iterator);
    }

    for (int index = 0; index < le_device_db_max_count(); index++) {
        bond_le_t le;
        if (bonds_le_entry(index, &le)) {
            printf("[bonds] le      %s (%s), key size %u, %s\n", bd_addr_to_str(le.address),
                   le.address_type == BD_ADDR_TYPE_LE_PUBLIC ? "public" : "random",
                   (unsigned)le.key_size, le.secure_connection ? "secure connections" : "legacy");
            count++;
        }
        memset(&le, 0, sizeof le);
    }

    printf("[bonds] %d bond(s)\n", count);
}

void bonds_export(void)
{
#if BLUETEETH_BOND_EXPORT
    bond_record_t record;

    record.kind = BOND_RECORD_IDENTITY;
    if (!identity_export(&record.as.identity)) {
        printf("[bonds] identity keys not stored yet; wait for the radio to start\n");
        return;
    }
    printf("[bonds] --- copy the lines below into the other node, each as: import <line> ---\n");
    bonds_print_record(&record);

    btstack_link_key_iterator_t iterator;
    if (gap_link_key_iterator_init(&iterator)) {
        link_key_type_t type;
        record.kind = BOND_RECORD_CLASSIC;
        while (gap_link_key_iterator_get_next(&iterator, record.as.classic.address,
                                              record.as.classic.link_key, &type)) {
            record.as.classic.key_type = (uint8_t)type;
            bonds_print_record(&record);
        }
        gap_link_key_iterator_done(&iterator);
    }

    record.kind = BOND_RECORD_LE;
    for (int index = 0; index < le_device_db_max_count(); index++) {
        if (bonds_le_record(index, &record)) {
            bonds_print_record(&record);
        }
    }

    printf("[bonds] --- end ---\n");
    memset(&record, 0, sizeof record);
#else
    printf("[bonds] export isn't in this build\n");
#endif
}

bool bonds_import(const bond_record_t *record)
{
    switch (record->kind) {
    case BOND_RECORD_IDENTITY:
        return identity_import(&record->as.identity);
    case BOND_RECORD_CLASSIC:
        return bonds_import_classic(&record->as.classic);
    case BOND_RECORD_LE:
        return bonds_import_le(&record->as.le);
    default:
        return false;
    }
}

void bonds_forget_all(void)
{
    tv_node_bonds_cleared();
    gap_delete_all_link_keys();
    switch2_forget_all();
    for (int index = 0; index < le_device_db_max_count(); index++) {
        bonds_le_remove(index);
    }
}

bool bonds_le_is_bonded(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    if (bonds_le_addresses_count != le_device_db_count()) {
        bonds_le_read_addresses();
    }
    for (int index = 0; index < NVM_NUM_DEVICE_DB_ENTRIES; index++) {
        const bonds_le_address_t *known = &bonds_le_addresses[index];
        if (known->type == address_type && address_type != BD_ADDR_TYPE_UNKNOWN &&
            memcmp(known->address, address, BD_ADDR_LEN) == 0) {
            // Only flash says that a device is bonded. If it doesn't, a
            // change was missed: the list is read again too.
            if (bonds_le_slot_is(index, address_type, address)) {
                return true;
            }
            bonds_le_changed();
            return bonds_le_find(address_type, address) >= 0;
        }
    }
    return false;
}

void bonds_le_changed(void)
{
    bonds_le_addresses_count = -1;
}

bool bonds_le_resolves(const uint8_t irk[BOND_TEXT_KEY_LEN], uint8_t address_type,
                       const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    static const uint8_t none[BOND_TEXT_KEY_LEN] = {0};
    // Resolvable private: random, top two bits 0b01 (Core 5.3, Vol 6, Part B,
    // 1.3.2.2). A bond without an IRK has zeros.
    if (address_type != BD_ADDR_TYPE_LE_RANDOM || (address[0] & 0xC0) != 0x40 ||
        memcmp(irk, none, sizeof none) == 0) {
        return false;
    }
    // hash = ah(IRK, prand): the address is prand, then hash (Vol 3, Part H, 2.2.2).
    uint8_t block[16] = {0};
    uint8_t result[16];
    memcpy(&block[13], address, 3);
    return bonds_aes128(irk, block, result) && memcmp(&result[13], &address[3], 3) == 0;
}

int bonds_le_lookup(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    // An address the radio resolved itself comes with the identity types, 2
    // and 3 for 0 and 1 (Vol 4, Part E, 7.7.65.2).
    int found = bonds_le_find(address_type & 1, address);
    for (int index = 0; found < 0 && index < le_device_db_max_count(); index++) {
        int       type = BD_ADDR_TYPE_UNKNOWN;
        bd_addr_t identity;
        sm_key_t  irk;
        le_device_db_info(index, &type, identity, irk);
        if (type != BD_ADDR_TYPE_UNKNOWN && !tv_node_is_box((uint8_t)type, identity) &&
            bonds_le_resolves(irk, address_type, address)) {
            found = index;
        }
        memset(irk, 0, sizeof irk);
    }
    return found;
}

bool bonds_le_forget_device(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    int index = bonds_le_lookup(address_type, address);
    if (index < 0) {
        return false;
    }
    bonds_le_remove(index);
    return true;
}

int bonds_le_count(void)
{
    return le_device_db_count() - tv_node_boxes();
}

// =============================================================================
// Public API: bond sync
// =============================================================================

static int bonds_classic_count(void)
{
    int                         count = 0;
    btstack_link_key_iterator_t iterator;
    if (gap_link_key_iterator_init(&iterator)) {
        bd_addr_t       address;
        link_key_t      key;
        link_key_type_t type;
        while (gap_link_key_iterator_get_next(&iterator, address, key, &type)) {
            count++;
        }
        memset(key, 0, sizeof key);
        gap_link_key_iterator_done(&iterator);
    }
    return count;
}

int bonds_count(void)
{
    return bonds_classic_count() + bonds_le_count();
}

bool bonds_classic_record(const uint8_t address[BOND_TEXT_ADDRESS_LEN], bond_record_t *out)
{
    bd_addr_t       target;
    link_key_type_t type;
    memcpy(target, address, sizeof target);
    out->kind = BOND_RECORD_CLASSIC;
    if (!gap_get_link_key_for_bd_addr(target, out->as.classic.link_key, &type)) {
        memset(out, 0, sizeof *out);
        return false;
    }
    memcpy(out->as.classic.address, address, BOND_TEXT_ADDRESS_LEN);
    out->as.classic.key_type = (uint8_t)type;
    return true;
}

bool bonds_le_record(int index, bond_record_t *out)
{
    out->kind = BOND_RECORD_LE;
    if (index < 0 || index >= le_device_db_max_count() || !bonds_le_entry(index, &out->as.le) ||
        tv_node_is_box(out->as.le.address_type, out->as.le.address)) { // a box's stays here (tunnel.md §26)
        memset(out, 0, sizeof *out);
        return false;
    }
    return true;
}

int bonds_for_each(void (*visit)(const bond_record_t *record, void *context), void *context)
{
    int           count = 0;
    bond_record_t record;

    btstack_link_key_iterator_t iterator;
    if (gap_link_key_iterator_init(&iterator)) {
        link_key_type_t type;
        record.kind = BOND_RECORD_CLASSIC;
        while (gap_link_key_iterator_get_next(&iterator, record.as.classic.address,
                                              record.as.classic.link_key, &type)) {
            record.as.classic.key_type = (uint8_t)type;
            visit(&record, context);
            count++;
        }
        gap_link_key_iterator_done(&iterator);
    }

    for (int index = 0; index < le_device_db_max_count(); index++) {
        if (bonds_le_record(index, &record)) {
            visit(&record, context);
            count++;
        }
    }
    memset(&record, 0, sizeof record);
    return count;
}

bool bonds_room_for(bool is_le, uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    if (is_le) {
        return bonds_le_lookup(address_type, address) >= 0 ||
               le_device_db_count() < le_device_db_max_count();
    }
    bond_record_t existing;
    bool          known = bonds_classic_record(address, &existing);
    memset(&existing, 0, sizeof existing);
    return known || bonds_classic_count() < NVM_NUM_LINK_KEYS;
}

// Field by field: the structs have padding.
static bool bonds_le_same(const bond_le_t *a, const bond_le_t *b)
{
    return a->address_type == b->address_type &&
           memcmp(a->address, b->address, sizeof a->address) == 0 &&
           memcmp(a->irk, b->irk, sizeof a->irk) == 0 && a->ediv == b->ediv &&
           memcmp(a->rand, b->rand, sizeof a->rand) == 0 &&
           memcmp(a->ltk, b->ltk, sizeof a->ltk) == 0 && a->key_size == b->key_size &&
           a->authenticated == b->authenticated && a->authorized == b->authorized &&
           a->secure_connection == b->secure_connection;
}

static bool bonds_classic_same(const bond_classic_t *a, const bond_classic_t *b)
{
    return memcmp(a->address, b->address, sizeof a->address) == 0 && a->key_type == b->key_type &&
           memcmp(a->link_key, b->link_key, sizeof a->link_key) == 0;
}

bool bonds_has(const bond_record_t *record)
{
    bond_record_t stored;
    bool          same;
    if (record->kind == BOND_RECORD_CLASSIC) {
        same = bonds_classic_record(record->as.classic.address, &stored) &&
               bonds_classic_same(&stored.as.classic, &record->as.classic);
    } else {
        const bond_le_t *le = &record->as.le;
        same = bonds_le_record(bonds_le_find(le->address_type, le->address), &stored) &&
               bonds_le_same(&stored.as.le, le);
    }
    memset(&stored, 0, sizeof stored);
    return same;
}

int bonds_store(const bond_record_t *record)
{
    if (bonds_has(record)) {
        return BONDS_STORED; // already stored as it is
    }
    if (record->kind == BOND_RECORD_CLASSIC) {
        const bond_classic_t *classic = &record->as.classic;
        return bonds_room_for(false, 0, classic->address) && bonds_import_classic(classic)
                   ? BONDS_STORED
                   : BONDS_TABLE_FULL;
    }
    const bond_le_t *le = &record->as.le;
    return bonds_room_for(true, le->address_type, le->address) && bonds_import_le(le)
               ? BONDS_STORED
               : BONDS_TABLE_FULL;
}

bool bonds_le_forget(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    int index = bonds_le_find(address_type, address);
    if (index < 0) {
        return false;
    }
    bonds_le_remove(index);
    return true;
}

bool bonds_forget(const uint8_t address[BOND_TEXT_ADDRESS_LEN])
{
    bond_record_t classic;
    bool          found = bonds_classic_record(address, &classic);
    memset(&classic, 0, sizeof classic);
    if (found) {
        bd_addr_t target;
        memcpy(target, address, sizeof target);
        gap_drop_link_key_for_bd_addr(target);
    }
    found = bonds_le_forget(BD_ADDR_TYPE_LE_PUBLIC, address) || found;
    found = bonds_le_forget(BD_ADDR_TYPE_LE_RANDOM, address) || found;
    found = switch2_forget(address) || found;
    return found;
}
