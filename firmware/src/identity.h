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
 * Stores `identity` as this node's identity. It takes effect the next time
 * Bluetooth powers on (radio_restart(), or a reboot): identity_power_on()
 * applies the address, and the Security Manager reloads IR/ER from flash
 * each time the stack reaches the working state (BTstack src/ble/sm.c).
 */
bool identity_import(const bond_identity_t *identity);

// The board's own address (Wi-Fi MAC + 1).
void identity_factory_address(uint8_t out[BOND_TEXT_ADDRESS_LEN]);

// Whether a shared identity was imported (not the factory one).
bool identity_imported(void);

// The address Bluetooth uses when it's on: the imported one, else the
// factory one. Unlike gap_local_bd_addr(), also right while Bluetooth is off.
void identity_address(uint8_t out[BOND_TEXT_ADDRESS_LEN]);

// Whether IR and ER are stored (the stack makes them the first time it
// starts on a board, if none were imported).
bool identity_keys_ready(void);

/*
 * The shared identity as this node would hand it on: identity_address() and
 * the stored IR/ER. False (and `out` zeroed) until the keys are ready. The
 * caller wipes `out` after use and never prints it.
 */
bool identity_current(bond_identity_t *out);

/*
 * Prints the active, stored and factory addresses. Never prints keys.
 */
void identity_print_status(void);

#endif // IDENTITY_H
