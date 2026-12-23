/*
 * The one USB Bluetooth adapter this program may open. See pc_adapter.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_adapter.h"

#include <Windows.h>
#include <SetupAPI.h>
#include <initguid.h>
#include <stdio.h>
#include <string.h>

// =============================================================================
// Constants
// =============================================================================

// The USB device interface class (Windows SDK, usbiodef.h: GUID_DEVINTERFACE_USB_DEVICE). Every USB
// device has one, whatever its driver.
DEFINE_GUID(PC_GUID_USB_DEVICE, 0xA5DCBF10, 0x6530, 0x11D2, 0x90, 0x1F, 0x00, 0xC0, 0x4F, 0xB9, 0x51, 0xED);

#define PC_ADAPTER_DRIVER_NAME_MAX 64
#define PC_ADAPTER_WINUSB_NAME     "WinUSB"

// =============================================================================
// State
// =============================================================================

static char pc_adapter_allowed_path[PC_ADAPTER_PATH_MAX];

// =============================================================================
// Helpers
// =============================================================================

// Fills `path` and `driver` for the n-th USB device interface; false when there is none.
static bool pc_adapter_enumerate(HDEVINFO devices, DWORD index, char *path, size_t path_size, char *driver,
                                 size_t driver_size)
{
    SP_DEVICE_INTERFACE_DATA interface_data = {.cbSize = sizeof interface_data};
    if (!SetupDiEnumDeviceInterfaces(devices, NULL, &PC_GUID_USB_DEVICE, index, &interface_data)) {
        return false;
    }
    DWORD needed = 0;
    SetupDiGetDeviceInterfaceDetailA(devices, &interface_data, NULL, 0, &needed, NULL);
    if (needed == 0 || needed > sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_A) + PC_ADAPTER_PATH_MAX) {
        return false;
    }
    SP_DEVICE_INTERFACE_DETAIL_DATA_A *detail = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, needed);
    if (detail == NULL) {
        return false;
    }
    detail->cbSize = sizeof *detail;
    SP_DEVINFO_DATA device = {.cbSize = sizeof device};
    bool            ok     = SetupDiGetDeviceInterfaceDetailA(devices, &interface_data, detail, needed, NULL, &device);
    if (ok) {
        strncpy_s(path, path_size, detail->DevicePath, _TRUNCATE);
        driver[0] = '\0';
        SetupDiGetDeviceRegistryPropertyA(devices, &device, SPDRP_SERVICE, NULL, (PBYTE)driver,
                                          (DWORD)(driver_size - 1), NULL);
    }
    HeapFree(GetProcessHeap(), 0, detail);
    return ok;
}

static bool pc_adapter_is_supported_model(const char *path)
{
    char lower[PC_ADAPTER_PATH_MAX];
    strncpy_s(lower, sizeof lower, path, _TRUNCATE);
    _strlwr_s(lower, sizeof lower);
    for (size_t i = 0; i < PC_ADAPTER_MODEL_COUNT; i++) {
        char needle[32];
        snprintf(needle, sizeof needle, "vid_%04x&pid_%04x", PC_ADAPTER_MODELS[i].vendor_id,
                 PC_ADAPTER_MODELS[i].product_id);
        if (strstr(lower, needle) != NULL) {
            return true;
        }
    }
    return false;
}

// =============================================================================
// Public API
// =============================================================================

int pc_adapter_list(void)
{
    HDEVINFO devices = SetupDiGetClassDevsA(&PC_GUID_USB_DEVICE, NULL, NULL, DIGCF_DEVICEINTERFACE | DIGCF_PRESENT);
    if (devices == INVALID_HANDLE_VALUE) {
        fprintf(stderr, "could not list the USB devices (error %lu)\n", GetLastError());
        return 0;
    }
    int  found = 0;
    char path[PC_ADAPTER_PATH_MAX];
    char driver[PC_ADAPTER_DRIVER_NAME_MAX];
    for (DWORD index = 0; pc_adapter_enumerate(devices, index, path, sizeof path, driver, sizeof driver); index++) {
        if (!pc_adapter_is_supported_model(path)) {
            continue;
        }
        found++;
        printf("adapter %d: %s\n  driver: %s%s\n", found, path, driver[0] ? driver : "none",
               _stricmp(driver, PC_ADAPTER_WINUSB_NAME) == 0 ? "" : " (not WinUSB: the program cannot use it yet)");
    }
    SetupDiDestroyDeviceInfoList(devices);
    return found;
}

pc_adapter_status_t pc_adapter_check(const char *path)
{
    HDEVINFO devices = SetupDiGetClassDevsA(&PC_GUID_USB_DEVICE, NULL, NULL, DIGCF_DEVICEINTERFACE | DIGCF_PRESENT);
    if (devices == INVALID_HANDLE_VALUE) {
        return PC_ADAPTER_NOT_FOUND;
    }
    pc_adapter_status_t status = PC_ADAPTER_NOT_FOUND;
    char                found_path[PC_ADAPTER_PATH_MAX];
    char                driver[PC_ADAPTER_DRIVER_NAME_MAX];
    for (DWORD index = 0; pc_adapter_enumerate(devices, index, found_path, sizeof found_path, driver, sizeof driver);
         index++) {
        if (_stricmp(found_path, path) != 0) {
            continue;
        }
        if (!pc_adapter_is_supported_model(found_path)) {
            status = PC_ADAPTER_WRONG_MODEL;
        } else if (_stricmp(driver, PC_ADAPTER_WINUSB_NAME) != 0) {
            status = PC_ADAPTER_NOT_WINUSB;
        } else {
            status = PC_ADAPTER_OK;
        }
        break;
    }
    SetupDiDestroyDeviceInfoList(devices);
    return status;
}

const char *pc_adapter_status_text(pc_adapter_status_t status)
{
    switch (status) {
    case PC_ADAPTER_OK:
        return "ok";
    case PC_ADAPTER_NOT_FOUND:
        return "no USB device has that path (is the adapter plugged in? run without --adapter to list them)";
    case PC_ADAPTER_WRONG_MODEL:
        return "that USB device is not a supported adapter (" PC_ADAPTER_MODELS_TEXT ")";
    case PC_ADAPTER_NOT_WINUSB:
        return "the adapter is not on the WinUSB driver; nothing was changed";
    }
    return "unknown";
}

bool pc_adapter_present(const char *path)
{
    return pc_adapter_check(path) != PC_ADAPTER_NOT_FOUND;
}

void pc_adapter_allow_only(const char *path)
{
    strncpy_s(pc_adapter_allowed_path, sizeof pc_adapter_allowed_path, path, _TRUNCATE);
}

bool pc_adapter_path_allowed(const char *path)
{
    return pc_adapter_allowed_path[0] != '\0' && _stricmp(path, pc_adapter_allowed_path) == 0;
}
