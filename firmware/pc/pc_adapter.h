/*
 * The one USB Bluetooth adapter this program may open (plan §3.1): found, listed and checked by its
 * device path, never "the first match".
 */

#ifndef BLUETEETH_PC_ADAPTER_H
#define BLUETEETH_PC_ADAPTER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

// The supported adapters: Realtek RTL8761B dongles, by USB ID. The first two were tried with Blueteeth; the rest are
// the ones Linux's own driver lists for this chip (drivers/bluetooth/btusb.c). The program also checks the chip
// itself before it loads any firmware (pc_main.c). packaging/linux/70-blueteeth.rules has the same list
// (packaging/linux/build-packages.sh checks).
typedef struct {
    uint16_t vendor_id;
    uint16_t product_id;
} pc_adapter_model_t;

static const pc_adapter_model_t PC_ADAPTER_MODELS[] = {
    {0x2C0A, 0x8761}, // RTL8761BU; tested with controllers
    {0x14B0, 0x047A}, // "Generic Bluetooth Adapter", RTL8761B inside; runs as a node
    {0x0BDA, 0x8771}, // Realtek's own ID, on many unbranded adapters
    {0x2357, 0x0604}, // TP-Link UB500
    {0x0B05, 0x190E}, // ASUS USB-BT500
    {0x7392, 0xC611}, // Edimax BT-8500
    {0x2B89, 0x8761}, // UGREEN
    {0x2550, 0x8761},
    {0x6655, 0x8771},
};
#define PC_ADAPTER_MODEL_COUNT (sizeof PC_ADAPTER_MODELS / sizeof PC_ADAPTER_MODELS[0])

// For messages: the supported adapters.
#define PC_ADAPTER_MODELS_TEXT "Realtek RTL8761B; the USB IDs are in docs/software-node.md"

// Whether a USB vendor and product ID is a supported adapter.
static inline bool pc_adapter_model_is_supported(uint16_t vendor_id, uint16_t product_id)
{
    for (size_t i = 0; i < PC_ADAPTER_MODEL_COUNT; i++) {
        if (PC_ADAPTER_MODELS[i].vendor_id == vendor_id && PC_ADAPTER_MODELS[i].product_id == product_id) {
            return true;
        }
    }
    return false;
}

// Windows paths are at most 32767 characters; a USB device interface path is far shorter.
#define PC_ADAPTER_PATH_MAX 512

// =============================================================================
// Types
// =============================================================================

typedef enum {
    PC_ADAPTER_OK,
    PC_ADAPTER_NOT_FOUND,   // no USB device has that path
    PC_ADAPTER_WRONG_MODEL, // a USB device, but not the supported adapter
    PC_ADAPTER_NOT_WINUSB,  // the right adapter, still on another driver (Windows)
    PC_ADAPTER_NO_ACCESS,   // the right adapter, but this account may not open it (Linux)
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
