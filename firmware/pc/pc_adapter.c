/*
 * The parts of pc_adapter.h every system shares; the rest is in pc_adapter_windows.c and linux/pc_adapter_linux.c.
 */

#include "pc_adapter.h"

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
    case PC_ADAPTER_NO_ACCESS:
        return "this account may not open the adapter (the package's udev rule lets the blueteeth account)";
    }
    return "unknown";
}
