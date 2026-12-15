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
// builds with BT_ROAM_BOND_EXPORT (standards §1.2's one exception).
void bonds_export(void);

// Stores one parsed record. Identity records take effect after a reboot.
bool bonds_import(const bond_record_t *record);

// Deletes every Classic and LE bond. The identity is kept.
void bonds_forget_all(void);

// Whether an LE bond exists for this exact address and type.
bool bonds_le_is_bonded(uint8_t address_type, const uint8_t address[BOND_TEXT_ADDRESS_LEN]);

// Number of LE bonds.
int bonds_le_count(void);

#endif // BONDS_H
