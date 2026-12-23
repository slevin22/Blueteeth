/*
 * Bond storage: Classic link keys and the LE device database, both kept in
 * flash by BTstack. Lists, exports and imports them for the M1 manual copy
 * from node A to node B (plan §7, M1).
 */

#ifndef BONDS_H
#define BONDS_H

#include <stdbool.h>
#include <stdint.h>

#include "bond_text.h"

// =============================================================================
// Public API
// =============================================================================

// Prints every bond's address and type. Never prints keys.
void bonds_list(void);

// Prints the identity and every bond as import lines, keys included. Only in
// builds with BLUETEETH_BOND_EXPORT (standards §1.2's one exception).
void bonds_export(void);

// Stores one parsed record. Identity records take effect after a reboot.
bool bonds_import(const bond_record_t *record);

// Deletes every Classic and LE bond. The identity is kept.
void bonds_forget_all(void);

// Whether an LE bond exists for this exact address and type. Asked for every
// advertisement: from addresses kept in RAM, so a no reads no flash.
bool bonds_le_is_bonded(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// BTstack may have stored or replaced an LE bond itself (a pairing), or Bluetooth
// was switched on or off: the addresses kept in RAM are read again when next
// needed. This module does it itself for its own changes.
void bonds_le_changed(void);

// Whether `address` is a private address made with this identity resolving key.
bool bonds_le_resolves(const uint8_t irk[BOND_TEXT_KEY_LEN], uint8_t address_type,
                       const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// The device DB slot of the bond with the device that uses `address`: its
// identity address, or a private one made with the bond's key; -1 for none.
// Up to one AES per bond: not for hot paths.
int bonds_le_lookup(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// Forgets the bond bonds_le_lookup() finds. Returns whether there was one.
bool bonds_le_forget_device(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// Number of LE bonds.
int bonds_le_count(void);

// Number of Classic and LE bonds (the identity not counted). Reads every
// Classic link key's tag: not for hot paths.
int bonds_count(void);

// =============================================================================
// Public API: bond sync (protocol/tunnel.md §12)
// =============================================================================
//
// Records filled in here hold keys: callers wipe them after use and never
// print them.

enum {
    BONDS_STORED     = 0,
    BONDS_TABLE_FULL = 1,
};

// Calls `visit` with every Classic and LE bond (not the identity). Returns
// how many there were.
int bonds_for_each(void (*visit)(const bond_record_t *record, void *context), void *context);

// The Classic bond for `address`, or the LE bond in device DB slot `index`.
bool bonds_classic_record(const uint8_t address[BOND_TEXT_ADDRESS_LEN], bond_record_t *out);
bool bonds_le_record(int index, bond_record_t *out);

// Stores a Classic or LE record, replacing one for the same address.
// BONDS_TABLE_FULL instead of pushing out another device's bond. A record
// identical to the stored one isn't written again.
int bonds_store(const bond_record_t *record);

// Whether a Classic or LE record is stored exactly as it is.
bool bonds_has(const bond_record_t *record);

// Whether a new bond with this device would fit without pushing out another.
bool bonds_room_for(bool is_le, uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// Forgets the LE bond with this exact address and type. Returns whether there was one.
bool bonds_le_forget(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// Forgets everything about `address`: its Classic link key, LE bonds of
// either address type and a Switch 2 controller's claim. Returns whether
// there was anything.
bool bonds_forget(const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

#endif // BONDS_H
