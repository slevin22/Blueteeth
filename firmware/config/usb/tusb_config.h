/*
 * TinyUSB configuration for node images with the USB tunnel (M4 onwards).
 *
 * Only on the include path of those images: it replaces the one in
 * pico_stdio_usb, which configures the serial console alone.
 *
 * Interfaces (see usb_descriptors.c): serial console (CDC), picotool reset
 * (vendor, served by the SDK's reset driver) and the tunnel (vendor, served
 * by TinyUSB's vendor class).
 */

#ifndef BLUETEETH_TUSB_CONFIG_H
#define BLUETEETH_TUSB_CONFIG_H

// The SDK's reset driver (reset_interface.c) takes its settings from here.
#include "pico/stdio_usb.h"

#define CFG_TUSB_RHPORT0_MODE  (OPT_MODE_DEVICE)
#define CFG_TUD_ENDPOINT0_SIZE 64

// Serial console.
#define CFG_TUD_CDC            1
#define CFG_TUD_CDC_RX_BUFSIZE 256
#define CFG_TUD_CDC_TX_BUFSIZE 256
#define CFG_TUD_CDC_EP_BUFSIZE 64

// Tunnel. The buffers hold several full-speed packets, so a burst of reports
// waits in the buffer rather than in the Bluetooth code.
#define CFG_TUD_VENDOR            1
#define CFG_TUD_VENDOR_EPSIZE     64
#define CFG_TUD_VENDOR_RX_BUFSIZE 512
#define CFG_TUD_VENDOR_TX_BUFSIZE 512

// Four controllers for a game console, in place of the rest: the board's node
// setting chooses (src/console_node.h).
#if BLUETEETH_CONSOLE_USB
#define CFG_TUD_HID            4 // CONSOLE_USB_PADS
#define CFG_TUD_HID_EP_BUFSIZE 64
#endif

#endif
