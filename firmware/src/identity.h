/*
 * The node identity every node shares (plan §3.1): the public BD_ADDR, and
 * the LE root keys IR/ER from which BTstack derives its IRK.
 *
 * All three live in BTstack's TLV flash store. IR/ER use the Security
 * Manager's own tags, so BTstack loads them itself when the stack comes up;
 * the address uses our tag and is applied by identity_power_on().
 */

#ifndef IDENTITY_H
#define IDENTITY_H

#include <stdbool.h>

#include "bond_text.h"

// =============================================================================
// Public API
// =============================================================================

/*
 * Powers the radio on and applies the stored shared address, if any.
 * Always use this instead of hci_power_control(HCI_POWER_ON).
 */
void identity_power_on(void);

/*
 * Fills `out` with this node's current identity: its active address and
 * stored IR/ER. False if IR/ER aren't stored yet (the stack has never
 * reached the working state on this board).
 */
bool identity_export(bond_identity_t *out);

/*
 * Stores `identity` as this node's identity. It takes effect on the next
 * boot, because the Security Manager only loads IR/ER at start-up.
 */
bool identity_import(const bond_identity_t *identity);

/*
 * Prints the active, stored and factory addresses. Never prints keys.
 */
void identity_print_status(void);

#endif // IDENTITY_H
