/*
 * USB identity of a node with the tunnel (plan §7, M4).
 *
 * One composite device:
 *   interfaces 0-1  serial console (CDC), as before
 *   interface 2     picotool reset, so nodes still flash without BOOTSEL
 *   interface 3     tunnel: vendor class, one bulk endpoint each way
 *
 * Microsoft OS 2.0 descriptors bind WinUSB to interfaces 2 and 3, so Windows
 * needs no driver install. The device ID is a pid.codes test ID for
 * development; the release needs its own.
 */

#ifndef USB_DESCRIPTORS_H
#define USB_DESCRIPTORS_H

// =============================================================================
// Constants
// =============================================================================

enum {
    USB_VENDOR_ID  = 0x1209, // pid.codes
    USB_PRODUCT_ID = 0x0002, // pid.codes test ID (development only)

    USB_ITF_CONSOLE = 0, // and 1
    USB_ITF_RESET   = 2,
    USB_ITF_TUNNEL  = 3,
    USB_ITF_COUNT   = 4,

    USB_EP_CONSOLE_NOTIFY = 0x81,
    USB_EP_CONSOLE_OUT    = 0x02,
    USB_EP_CONSOLE_IN     = 0x82,
    USB_EP_TUNNEL_OUT     = 0x03,
    USB_EP_TUNNEL_IN      = 0x83,
    USB_TUNNEL_PACKET     = 64, // full-speed bulk packet size
};

// The Windows device interface GUID of the tunnel, which the service looks
// for. Kept in step with the service by hand (protocol/tunnel.md).
#define USB_TUNNEL_INTERFACE_GUID "{b3a4598a-2a53-4631-981c-a6b169b94ffd}"

#endif
