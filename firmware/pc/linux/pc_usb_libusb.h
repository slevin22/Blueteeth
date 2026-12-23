/*
 * What the Linux parts of the PC node share about the adapter's USB side (pc_transport.c, pc_adapter_linux.c).
 */

#ifndef BLUETEETH_PC_USB_LIBUSB_H
#define BLUETEETH_PC_USB_LIBUSB_H

#include <stdbool.h>
#include <stdint.h>

// Prints every supported adapter as a line of JSON, then {"ok":true}: for the service (web/adapters.rs), which reads
// the same lines from blueteeth-winusb on Windows.
void pc_adapter_list_json(void);

// Whether the USB device on this bus and these ports is the adapter this program may open.
bool pc_adapter_place_allowed(int bus, const uint8_t *ports, int port_count);

// Gives the adapter at `path` back to Linux's own Bluetooth driver. Prints one line of JSON, {"ok":true} or why not;
// returns whether it worked.
bool pc_usb_give_back(const char *path);

#endif // BLUETEETH_PC_USB_LIBUSB_H
