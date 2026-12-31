/*
 * Gives the adapter the node's Bluetooth address (plan §3, stage 3): the shared address the service pushed, or the
 * adapter's own when there is none.
 *
 * The Realtek adapter takes its address from the settings loaded with its firmware (tools/adapter-test found the
 * place: setting 0x0030). To change it the program writes a copy of the stock settings with the address changed,
 * tells the adapter to drop its firmware (the command is not answered), waits, and starts the radio again, which
 * loads the firmware and the copy. Nothing is kept once the adapter loses power.
 */

#ifndef BLUETEETH_PC_ADDRESS_H
#define BLUETEETH_PC_ADDRESS_H

#include <stdbool.h>
#include <stdint.h>

// Where the stock settings file is, and where the changed copy is written, under the same name (the data folder,
// which must be another one). Call before pc_address_init().
void pc_address_set_paths(const char *stock_config_path, const char *data_folder);

// Registers for the radio's state. Whenever it comes up with an address other than the wanted one, the change
// above runs once; if the address is still wrong afterwards it says so and leaves it.
void pc_address_init(void);

// The wanted address may have changed (a shared identity was stored or removed): run the check again now if the
// radio is up; otherwise it runs when the radio comes up.
void pc_address_recheck(void);

// The adapter's own address, once known (kept in the data folder from the first start); false before that.
bool pc_address_own(uint8_t address[6]);

#endif // BLUETEETH_PC_ADDRESS_H
