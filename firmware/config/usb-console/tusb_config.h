/*
 * TinyUSB configuration for an image that is Pro Controllers to a console
 * (src/console_usb.c): one HID interface per controller, nothing else.
 */

#ifndef BLUETEETH_CONSOLE_TUSB_CONFIG_H
#define BLUETEETH_CONSOLE_TUSB_CONFIG_H

#define CFG_TUSB_RHPORT0_MODE  (OPT_MODE_DEVICE)
#define CFG_TUD_ENDPOINT0_SIZE 64

#define CFG_TUD_HID            4 // CONSOLE_USB_PADS
#define CFG_TUD_HID_EP_BUFSIZE 64

#endif
