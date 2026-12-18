/*
 * The one USB Bluetooth adapter this program may open (plan §3.1): found, listed and checked by its
 * Windows device path, never "the first match".
 */

#ifndef BLUETEETH_PC_ADAPTER_H
#define BLUETEETH_PC_ADAPTER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

// The supported adapter: a Realtek RTL8761BU dongle (tools/adapter-test).
#define PC_ADAPTER_VENDOR_ID  0x2C0A
#define PC_ADAPTER_PRODUCT_ID 0x8761

// Windows paths are at most 32767 characters; a USB device interface path is far shorter.
#define PC_ADAPTER_PATH_MAX 512

// =============================================================================
// Types
// =============================================================================

typedef enum {
    PC_ADAPTER_OK,
    PC_ADAPTER_NOT_FOUND,   // no USB device has that path
    PC_ADAPTER_WRONG_MODEL, // a USB device, but not the supported adapter
    PC_ADAPTER_NOT_WINUSB,  // the right adapter, still on another driver
} pc_adapter_status_t;

// =============================================================================
// Public API
// =============================================================================

// Prints every supported adapter that is plugged in (path and driver) and returns how many.
int pc_adapter_list(void);

// Whether `path` names the supported adapter, and if not, why.
pc_adapter_status_t pc_adapter_check(const char *path);

// A message for a status other than PC_ADAPTER_OK.
const char *pc_adapter_status_text(pc_adapter_status_t status);

// Whether the adapter with this path is still plugged in.
bool pc_adapter_present(const char *path);

// From now on the transport may open only this path (case does not matter).
void pc_adapter_allow_only(const char *path);

// Whether the transport may open `path`.
bool pc_adapter_path_allowed(const char *path);

#endif // BLUETEETH_PC_ADAPTER_H
