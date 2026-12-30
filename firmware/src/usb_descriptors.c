/*
 * USB descriptors for a node with the tunnel. See usb_descriptors.h.
 *
 * TinyUSB calls these from tud_task(), on the BTstack run loop.
 */

// =============================================================================
// Includes
// =============================================================================

#include "usb_descriptors.h"

#include <stddef.h>
#include <stdint.h>

#if BLUETEETH_CONSOLE_USB
#include "console_node.h"
#include "console_usb.h"
#endif
#include "pico/unique_id.h"
#include "pico/usb_reset_interface.h"
#include "tusb.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    STR_LANGUAGE = 0,
    STR_MANUFACTURER,
    STR_PRODUCT,
    STR_SERIAL,
    STR_CONSOLE,
    STR_RESET,
    STR_TUNNEL,
    STR_COUNT,
};

enum {
    CONSOLE_NOTIFY_SIZE = 8,
    RESET_DESC_LEN      = 9, // interface only, no endpoints
    CONFIG_DESC_LEN = TUD_CONFIG_DESC_LEN + TUD_CDC_DESC_LEN + RESET_DESC_LEN + TUD_VENDOR_DESC_LEN,
    MAX_POWER_MA    = 250,

    // Vendor request that fetches the Microsoft OS 2.0 descriptor set.
    MS_OS_20_VENDOR_CODE = 1,
    MS_OS_20_INDEX       = 7, // wIndex of that request, fixed by Microsoft

    // Sizes of the descriptor set's parts (Microsoft OS 2.0 specification).
    MS_OS_20_SET_HEADER_LEN      = 10,
    MS_OS_20_CONFIG_HEADER_LEN   = 8,
    MS_OS_20_FUNCTION_HEADER_LEN = 8,
    MS_OS_20_COMPATIBLE_ID_LEN   = 20,
    MS_OS_20_RESET_PROPERTY_LEN  = 128, // DeviceInterfaceGUID, REG_SZ
    MS_OS_20_TUNNEL_PROPERTY_LEN = 132, // DeviceInterfaceGUIDs, REG_MULTI_SZ
    MS_OS_20_RESET_FUNCTION_LEN  = MS_OS_20_FUNCTION_HEADER_LEN + MS_OS_20_COMPATIBLE_ID_LEN +
        MS_OS_20_RESET_PROPERTY_LEN,
    MS_OS_20_TUNNEL_FUNCTION_LEN = MS_OS_20_FUNCTION_HEADER_LEN + MS_OS_20_COMPATIBLE_ID_LEN +
        MS_OS_20_TUNNEL_PROPERTY_LEN,
    MS_OS_20_CONFIG_LEN = MS_OS_20_CONFIG_HEADER_LEN + MS_OS_20_RESET_FUNCTION_LEN +
        MS_OS_20_TUNNEL_FUNCTION_LEN,
    MS_OS_20_TOTAL_LEN = MS_OS_20_SET_HEADER_LEN + MS_OS_20_CONFIG_LEN,

    REG_SZ       = 1,
    REG_MULTI_SZ = 7,

    BOS_TOTAL_LEN = TUD_BOS_DESC_LEN + TUD_BOS_MICROSOFT_OS_DESC_LEN,

    MAX_STRING_CHARS = 32,
};

// bcdUSB 2.1: tells Windows to ask for the BOS descriptor, which points it at
// the Microsoft OS 2.0 descriptor set.
static const tusb_desc_device_t DEVICE_DESCRIPTOR = {
    .bLength            = sizeof(tusb_desc_device_t),
    .bDescriptorType    = TUSB_DESC_DEVICE,
    .bcdUSB             = 0x0210,
    .bDeviceClass       = TUSB_CLASS_MISC, // composite with an interface association
    .bDeviceSubClass    = MISC_SUBCLASS_COMMON,
    .bDeviceProtocol    = MISC_PROTOCOL_IAD,
    .bMaxPacketSize0    = CFG_TUD_ENDPOINT0_SIZE,
    .idVendor           = USB_VENDOR_ID,
    .idProduct          = USB_PRODUCT_ID,
    .bcdDevice          = 0x0101, // bump when descriptors change: Windows re-reads them
    .iManufacturer      = STR_MANUFACTURER,
    .iProduct           = STR_PRODUCT,
    .iSerialNumber      = STR_SERIAL,
    .bNumConfigurations = 1,
};

static const uint8_t CONFIG_DESCRIPTOR[] = {
    TUD_CONFIG_DESCRIPTOR(1, USB_ITF_COUNT, 0, CONFIG_DESC_LEN, 0, MAX_POWER_MA),

    TUD_CDC_DESCRIPTOR(USB_ITF_CONSOLE, STR_CONSOLE, USB_EP_CONSOLE_NOTIFY, CONSOLE_NOTIFY_SIZE,
                       USB_EP_CONSOLE_OUT, USB_EP_CONSOLE_IN, CFG_TUD_CDC_EP_BUFSIZE),

    // The SDK's reset driver claims this one by its subclass and protocol.
    RESET_DESC_LEN,
    TUSB_DESC_INTERFACE,
    USB_ITF_RESET,
    0,
    0,
    TUSB_CLASS_VENDOR_SPECIFIC,
    RESET_INTERFACE_SUBCLASS,
    RESET_INTERFACE_PROTOCOL,
    STR_RESET,

    // Subclass and protocol 0, which the reset driver ignores, so TinyUSB's
    // vendor class takes it.
    TUD_VENDOR_DESCRIPTOR(USB_ITF_TUNNEL, STR_TUNNEL, USB_EP_TUNNEL_OUT, USB_EP_TUNNEL_IN,
                          USB_TUNNEL_PACKET),
};
TU_VERIFY_STATIC(sizeof CONFIG_DESCRIPTOR == CONFIG_DESC_LEN, "configuration length");

static const uint8_t BOS_DESCRIPTOR[] = {
    TUD_BOS_DESCRIPTOR(BOS_TOTAL_LEN, 1),
    TUD_BOS_MS_OS_20_DESCRIPTOR(MS_OS_20_TOTAL_LEN, MS_OS_20_VENDOR_CODE),
};
TU_VERIFY_STATIC(sizeof BOS_DESCRIPTOR == BOS_TOTAL_LEN, "BOS length");

// WinUSB on the reset interface (with the GUID picotool expects) and on the
// tunnel (with ours). Strings are UTF-16LE, as the format requires.
static const uint8_t MS_OS_20_DESCRIPTOR[] = {
    // Set header: length, type, Windows 8.1 or later, total length
    U16_TO_U8S_LE(MS_OS_20_SET_HEADER_LEN),
    U16_TO_U8S_LE(MS_OS_20_SET_HEADER_DESCRIPTOR),
    U32_TO_U8S_LE(0x06030000),
    U16_TO_U8S_LE(MS_OS_20_TOTAL_LEN),

    // Configuration subset header: length, type, configuration index, reserved, length
    U16_TO_U8S_LE(MS_OS_20_CONFIG_HEADER_LEN),
    U16_TO_U8S_LE(MS_OS_20_SUBSET_HEADER_CONFIGURATION),
    0,
    0,
    U16_TO_U8S_LE(MS_OS_20_CONFIG_LEN),

    // --- Reset interface ---
    U16_TO_U8S_LE(MS_OS_20_FUNCTION_HEADER_LEN),
    U16_TO_U8S_LE(MS_OS_20_SUBSET_HEADER_FUNCTION),
    USB_ITF_RESET,
    0,
    U16_TO_U8S_LE(MS_OS_20_RESET_FUNCTION_LEN),

    U16_TO_U8S_LE(MS_OS_20_COMPATIBLE_ID_LEN),
    U16_TO_U8S_LE(MS_OS_20_FEATURE_COMPATBLE_ID),
    'W',
    'I',
    'N',
    'U',
    'S',
    'B',
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,

    U16_TO_U8S_LE(MS_OS_20_RESET_PROPERTY_LEN),
    U16_TO_U8S_LE(MS_OS_20_FEATURE_REG_PROPERTY),
    U16_TO_U8S_LE(REG_SZ),
    U16_TO_U8S_LE(40),
    'D',
    0,
    'e',
    0,
    'v',
    0,
    'i',
    0,
    'c',
    0,
    'e',
    0,
    'I',
    0,
    'n',
    0,
    't',
    0,
    'e',
    0,
    'r',
    0,
    'f',
    0,
    'a',
    0,
    'c',
    0,
    'e',
    0,
    'G',
    0,
    'U',
    0,
    'I',
    0,
    'D',
    0,
    0,
    0,
    U16_TO_U8S_LE(78),
    '{',
    0,
    'b',
    0,
    'c',
    0,
    '7',
    0,
    '3',
    0,
    '9',
    0,
    '8',
    0,
    'c',
    0,
    '1',
    0,
    '-',
    0,
    '7',
    0,
    '3',
    0,
    'c',
    0,
    'd',
    0,
    '-',
    0,
    '4',
    0,
    'c',
    0,
    'b',
    0,
    '7',
    0,
    '-',
    0,
    '9',
    0,
    '8',
    0,
    'b',
    0,
    '8',
    0,
    '-',
    0,
    '9',
    0,
    '1',
    0,
    '3',
    0,
    'a',
    0,
    '8',
    0,
    'f',
    0,
    'c',
    0,
    'a',
    0,
    '7',
    0,
    'b',
    0,
    'f',
    0,
    '6',
    0,
    '}',
    0,
    0,
    0,

    // --- Tunnel interface ---
    U16_TO_U8S_LE(MS_OS_20_FUNCTION_HEADER_LEN),
    U16_TO_U8S_LE(MS_OS_20_SUBSET_HEADER_FUNCTION),
    USB_ITF_TUNNEL,
    0,
    U16_TO_U8S_LE(MS_OS_20_TUNNEL_FUNCTION_LEN),

    U16_TO_U8S_LE(MS_OS_20_COMPATIBLE_ID_LEN),
    U16_TO_U8S_LE(MS_OS_20_FEATURE_COMPATBLE_ID),
    'W',
    'I',
    'N',
    'U',
    'S',
    'B',
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,

    U16_TO_U8S_LE(MS_OS_20_TUNNEL_PROPERTY_LEN),
    U16_TO_U8S_LE(MS_OS_20_FEATURE_REG_PROPERTY),
    U16_TO_U8S_LE(REG_MULTI_SZ),
    U16_TO_U8S_LE(42),
    'D',
    0,
    'e',
    0,
    'v',
    0,
    'i',
    0,
    'c',
    0,
    'e',
    0,
    'I',
    0,
    'n',
    0,
    't',
    0,
    'e',
    0,
    'r',
    0,
    'f',
    0,
    'a',
    0,
    'c',
    0,
    'e',
    0,
    'G',
    0,
    'U',
    0,
    'I',
    0,
    'D',
    0,
    's',
    0,
    0,
    0,
    U16_TO_U8S_LE(80),
    // USB_TUNNEL_INTERFACE_GUID, then the empty string that ends a REG_MULTI_SZ
    '{',
    0,
    'b',
    0,
    '3',
    0,
    'a',
    0,
    '4',
    0,
    '5',
    0,
    '9',
    0,
    '8',
    0,
    'a',
    0,
    '-',
    0,
    '2',
    0,
    'a',
    0,
    '5',
    0,
    '3',
    0,
    '-',
    0,
    '4',
    0,
    '6',
    0,
    '3',
    0,
    '1',
    0,
    '-',
    0,
    '9',
    0,
    '8',
    0,
    '1',
    0,
    'c',
    0,
    '-',
    0,
    'a',
    0,
    '6',
    0,
    'b',
    0,
    '1',
    0,
    '6',
    0,
    '9',
    0,
    'b',
    0,
    '9',
    0,
    '4',
    0,
    'f',
    0,
    'f',
    0,
    'd',
    0,
    '}',
    0,
    0,
    0,
    0,
    0,
};
TU_VERIFY_STATIC(sizeof MS_OS_20_DESCRIPTOR == MS_OS_20_TOTAL_LEN, "MS OS 2.0 length");

static const char *const STRINGS[STR_COUNT] = {
    [STR_MANUFACTURER] = "Blueteeth",
    [STR_PRODUCT]      = "Blueteeth node",
    [STR_SERIAL]       = NULL, // the board's unique ID, filled in on request
    [STR_CONSOLE]      = "Blueteeth console",
    [STR_RESET]        = "Reset",
    [STR_TUNNEL]       = "Blueteeth tunnel",
};

// =============================================================================
// State
// =============================================================================

static uint16_t usb_string_buffer[1 + MAX_STRING_CHARS]; // header + UTF-16 code units

// =============================================================================
// TinyUSB callbacks
// =============================================================================

const uint8_t *tud_descriptor_device_cb(void)
{
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        return console_usb_device_descriptor();
    }
#endif
    return (const uint8_t *)&DEVICE_DESCRIPTOR;
}

const uint8_t *tud_descriptor_configuration_cb(uint8_t index)
{
    (void)index;
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        return console_usb_configuration();
    }
#endif
    return CONFIG_DESCRIPTOR;
}

const uint8_t *tud_descriptor_bos_cb(void)
{
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        return console_usb_bos();
    }
#endif
    return BOS_DESCRIPTOR;
}

const uint16_t *tud_descriptor_string_cb(uint8_t index, uint16_t langid)
{
    (void)langid;
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        return console_usb_string(index);
    }
#endif
    char        serial[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    const char *text;
    size_t      length = 0;

    if (index == STR_LANGUAGE) {
        usb_string_buffer[1] = 0x0409; // English (US)
        length               = 1;
    } else if (index < STR_COUNT) {
        if (index == STR_SERIAL) {
            pico_get_unique_board_id_string(serial, sizeof serial);
            text = serial;
        } else {
            text = STRINGS[index];
        }
        // ASCII only, so each character is one UTF-16 code unit.
        while (text[length] != '\0' && length < MAX_STRING_CHARS) {
            usb_string_buffer[1 + length] = (uint8_t)text[length];
            length++;
        }
    } else {
        return NULL;
    }
    usb_string_buffer[0] = (uint16_t)((TUSB_DESC_STRING << 8) | (2 * length + 2));
    return usb_string_buffer;
}

// Device-level vendor requests. Only the Microsoft OS 2.0 descriptor request
// is answered; anything else is stalled. (TinyUSB routes requests to the
// tunnel interface here too; the tunnel has none.)
bool tud_vendor_control_xfer_cb(uint8_t rhport, uint8_t stage,
                                const tusb_control_request_t *request)
{
    if (stage != CONTROL_STAGE_SETUP) {
        return true;
    }
#if BLUETEETH_CONSOLE_USB
    if (console_node_on()) {
        return console_usb_vendor_request(rhport, stage, request);
    }
#endif
    if (request->bmRequestType_bit.type == TUSB_REQ_TYPE_VENDOR &&
        request->bRequest == MS_OS_20_VENDOR_CODE && request->wIndex == MS_OS_20_INDEX) {
        return tud_control_xfer(rhport, request, (void *)(uintptr_t)MS_OS_20_DESCRIPTOR,
                                sizeof MS_OS_20_DESCRIPTOR);
    }
    return false;
}
