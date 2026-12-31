/*
 * USB descriptors of the controllers a console's node shows. See
 * console_desc.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_desc.h"

#include <string.h>

#include "tusb.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    DESC_POWER_MA = 500,

    DESC_HID_CONFIG     = 9 + 9 + 9 + 7 + 7, // configuration, interface, HID, two endpoints
    DESC_HID_IN_CONFIG  = DESC_HID_CONFIG - 7,
    DESC_XBOX_CONFIG    = 9 + 9 + 7 + 7,
    DESC_XBOX360_PAD    = 9 + 16 + 7 + 7,
    DESC_XBOX360_PACKET = 32,
    DESC_MOUSE          = 9 + 9 + 7,

    // Sizes of the Microsoft OS 2.0 set's parts, as in usb_descriptors.c.
    DESC_MS_HEADER        = 10,
    DESC_MS_CONFIG_HEADER = 8,
    DESC_MS_FUNCTION      = 8,
    DESC_MS_COMPATIBLE_ID = 20,
    DESC_MS_MOST          = DESC_MS_HEADER + DESC_MS_CONFIG_HEADER +
        CONSOLE_KINDS_PADS * (DESC_MS_FUNCTION + DESC_MS_COMPATIBLE_ID),

    DESC_BOS = TUD_BOS_DESC_LEN + TUD_BOS_MICROSOFT_OS_DESC_LEN,
};

#define DEVICE(usb, vendor, product, version, strings)                                             \
    {                                                                                              \
        .bLength = sizeof(tusb_desc_device_t), .bDescriptorType = TUSB_DESC_DEVICE,                \
        .bcdUSB = (usb), .bMaxPacketSize0 = CFG_TUD_ENDPOINT0_SIZE, .idVendor = (vendor),          \
        .idProduct = (product), .bcdDevice = (version), .iManufacturer = (strings) > 0 ? 1 : 0,    \
        .iProduct = (strings) > 1 ? 2 : 0, .iSerialNumber = (strings) > 2 ? 3 : 0,                 \
        .bNumConfigurations = 1,                                                                   \
    }

// Windows remembers a set by these IDs, so its version says how many
// controllers there are (console_desc_init).
static const tusb_desc_device_t DEVICES[CONSOLE_KINDS] = {
    [CONSOLE_KIND_XBOX360]    = DEVICE(0x0210, 0x1209, 0x0003, 0x0200, 2), // pid.codes, a test ID
    [CONSOLE_KIND_DUALSHOCK3] = DEVICE(0x0200, 0x054C, 0x0268, 0x0100, 2),
    [CONSOLE_KIND_GAMECUBE]   = DEVICE(0x0200, 0x057E, 0x0337, 0x0100, 3),
    [CONSOLE_KIND_XBOX]       = DEVICE(0x0110, 0x045E, 0x0289, 0x0121, 0),
    [CONSOLE_KIND_PS_CLASSIC] = DEVICE(0x0200, 0x054C, 0x0CDA, 0x0100, 2),
};

static const char *const STRINGS[CONSOLE_KINDS][3] = {
    [CONSOLE_KIND_XBOX360]    = {"Blueteeth", "Blueteeth controllers", NULL},
    [CONSOLE_KIND_DUALSHOCK3] = {"Sony", "PLAYSTATION(R)3 Controller", NULL},
    [CONSOLE_KIND_GAMECUBE]   = {"Nintendo", "WUP-028", "000000000001"},
    [CONSOLE_KIND_PS_CLASSIC] = {"Sony Interactive Entertainment", "Controller", NULL},
};

// Each Xbox 360 controller's own name, which Steam and others show: by its
// interface if there are several, else as the device's.
enum { DESC_FIRST_PLAYER = 4 };
static const char *const PLAYERS[CONSOLE_KINDS_PADS] = {
    "Blueteeth player 1", "Blueteeth player 2", "Blueteeth player 3", "Blueteeth player 4"};

// clang-format off
#define CONFIG(interfaces, length, attributes)                                              \
    9, TUSB_DESC_CONFIGURATION, U16_TO_U8S_LE(length), (interfaces), 1, 0,                  \
    0x80 | (attributes), DESC_POWER_MA / 2
#define NAMED_INTERFACE(n, endpoints, class, subclass, protocol, name)                      \
    9, TUSB_DESC_INTERFACE, (n), 0, (endpoints), (class), (subclass), (protocol), (name)
#define INTERFACE(n, endpoints, class, subclass, protocol)                                  \
    NAMED_INTERFACE(n, endpoints, class, subclass, protocol, 0)
#define HID(version, reports)                                                               \
    9, HID_DESC_TYPE_HID, U16_TO_U8S_LE(version), 0, 1, HID_DESC_TYPE_REPORT,               \
    U16_TO_U8S_LE(sizeof (reports))
#define ENDPOINT(address, packet, every_ms)                                                 \
    7, TUSB_DESC_ENDPOINT, (address), TUSB_XFER_INTERRUPT, U16_TO_U8S_LE(packet), (every_ms)

// A Sixaxis's.
static const uint8_t DUALSHOCK3_REPORTS[] = {
    0x05, 0x01, 0x09, 0x04, 0xA1, 0x01, 0xA1, 0x02, 0x85, 0x01, 0x75, 0x08, 0x95, 0x01, 0x15, 0x00,
    0x26, 0xFF, 0x00, 0x81, 0x03, 0x75, 0x01, 0x95, 0x13, 0x15, 0x00, 0x25, 0x01, 0x35, 0x00, 0x45,
    0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x13, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0D, 0x06, 0x00, 0xFF,
    0x81, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x05, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x75, 0x08, 0x95,
    0x04, 0x35, 0x00, 0x46, 0xFF, 0x00, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x81, 0x02,
    0xC0, 0x05, 0x01, 0x75, 0x08, 0x95, 0x27, 0x09, 0x01, 0x81, 0x02, 0x75, 0x08, 0x95, 0x30, 0x09,
    0x01, 0x91, 0x02, 0x75, 0x08, 0x95, 0x30, 0x09, 0x01, 0xB1, 0x02, 0xC0, 0xA1, 0x02, 0x85, 0x02,
    0x75, 0x08, 0x95, 0x30, 0x09, 0x01, 0xB1, 0x02, 0xC0, 0xA1, 0x02, 0x85, 0xEE, 0x75, 0x08, 0x95,
    0x30, 0x09, 0x01, 0xB1, 0x02, 0xC0, 0xA1, 0x02, 0x85, 0xEF, 0x75, 0x08, 0x95, 0x30, 0x09, 0x01,
    0xB1, 0x02, 0xC0, 0xC0,
};
TU_VERIFY_STATIC(sizeof DUALSHOCK3_REPORTS == 148, "the real descriptor's length");

// One report of the adapter's: a vendor collection of bytes.
#define GAMECUBE_COLLECTION(id, count, item)                                                \
    0xA1, 0x01, 0x85, (id), 0x19, 0x00, 0x2A, 0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00,     \
    0x75, 0x08, 0x95, (count), (item), 0x00, 0xC0
static const uint8_t GAMECUBE_REPORTS[] = {
    0x05, 0x05, 0x09, 0x00,
    GAMECUBE_COLLECTION(0x11, 0x05, 0x91), GAMECUBE_COLLECTION(0x21, 0x25, 0x81),
    GAMECUBE_COLLECTION(0x12, 0x01, 0x91), GAMECUBE_COLLECTION(0x22, 0x19, 0x81),
    GAMECUBE_COLLECTION(0x13, 0x01, 0x91), GAMECUBE_COLLECTION(0x23, 0x02, 0x81),
    GAMECUBE_COLLECTION(0x14, 0x01, 0x91), GAMECUBE_COLLECTION(0x24, 0x02, 0x81),
    GAMECUBE_COLLECTION(0x15, 0x01, 0x91), GAMECUBE_COLLECTION(0x25, 0x02, 0x81),
};
TU_VERIFY_STATIC(sizeof GAMECUBE_REPORTS == 214, "the real descriptor's length");

static const uint8_t PS_CLASSIC_REPORTS[] = {
    0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0A, 0x05, 0x09,
    0x19, 0x01, 0x29, 0x0A, 0x81, 0x02, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x25, 0x02,
    0x35, 0x00, 0x45, 0x02, 0x75, 0x02, 0x95, 0x02, 0x81, 0x02, 0x75, 0x01, 0x95, 0x02, 0x81, 0x01,
    0xC0,
};
TU_VERIFY_STATIC(sizeof PS_CLASSIC_REPORTS == 49, "the real descriptor's length");

static const uint8_t DUALSHOCK3_CONFIG[] = {
    CONFIG(1, DESC_HID_CONFIG, 0),
    INTERFACE(0, 2, TUSB_CLASS_HID, 0, 0),
    HID(0x0111, DUALSHOCK3_REPORTS),
    ENDPOINT(0x02, 64, 1),
    ENDPOINT(0x81, 64, 1),
};
TU_VERIFY_STATIC(sizeof DUALSHOCK3_CONFIG == DESC_HID_CONFIG, "configuration length");

static const uint8_t GAMECUBE_CONFIG[] = {
    CONFIG(1, DESC_HID_CONFIG, 0x60), // as the real one: its own power, and it can wake
    INTERFACE(0, 2, TUSB_CLASS_HID, 0, 0),
    HID(0x0110, GAMECUBE_REPORTS),
    ENDPOINT(0x02, 5, 8),
    ENDPOINT(0x81, 37, 8),
};
TU_VERIFY_STATIC(sizeof GAMECUBE_CONFIG == DESC_HID_CONFIG, "configuration length");

static const uint8_t XBOX_CONFIG[] = {
    CONFIG(1, DESC_XBOX_CONFIG, 0),
    INTERFACE(0, 2, 0x58, 0x42, 0),
    ENDPOINT(0x81, 32, 4),
    ENDPOINT(0x02, 32, 4),
};
TU_VERIFY_STATIC(sizeof XBOX_CONFIG == DESC_XBOX_CONFIG, "configuration length");

static const uint8_t PS_CLASSIC_CONFIG[] = {
    CONFIG(1, DESC_HID_IN_CONFIG, 0),
    INTERFACE(0, 1, TUSB_CLASS_HID, 0, 0),
    HID(0x0111, PS_CLASSIC_REPORTS),
    ENDPOINT(0x81, 64, 10),
};
TU_VERIFY_STATIC(sizeof PS_CLASSIC_CONFIG == DESC_HID_IN_CONFIG, "configuration length");

// One Xbox 360 controller, with its undocumented class descriptor, as the
// service's xbox360.rs has it. That one names both endpoints too: Windows'
// driver shows no controller if they aren't the interface's own.
#define XBOX360_PAD(n)                                                                      \
    NAMED_INTERFACE(n, 2, TUSB_CLASS_VENDOR_SPECIFIC, 0x5D, 0x01, DESC_FIRST_PLAYER + (n)), \
    0x10, 0x21, 0x10, 0x01, 0x01, 0x24, 0x80 | ((n) + 1), 0x14, 0x03, 0x00, 0x03, 0x13,     \
    (n) + 1, 0x00, 0x03, 0x00,                                                              \
    ENDPOINT(0x80 | ((n) + 1), DESC_XBOX360_PACKET, 4),                                     \
    ENDPOINT((n) + 1, DESC_XBOX360_PACKET, 8)
static const uint8_t XBOX360_PADS[] = {
    XBOX360_PAD(0), XBOX360_PAD(1), XBOX360_PAD(2), XBOX360_PAD(3),
};
TU_VERIFY_STATIC(sizeof XBOX360_PADS == CONSOLE_KINDS_PADS * DESC_XBOX360_PAD, "a pad's length");

// A mouse after the Xbox 360 controllers, for touchpads: two buttons, X and Y
// of 16 bits, a wheel.
static const uint8_t MOUSE_REPORTS[] = {
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x02,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x81, 0x03, 0x05, 0x01,
    0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
};
// clang-format on

// =============================================================================
// State
// =============================================================================

static console_kinds_t    desc_kinds;
static tusb_desc_device_t desc_device;
static uint8_t            desc_xbox360[TUD_CONFIG_DESC_LEN + sizeof XBOX360_PADS + DESC_MOUSE];
static uint8_t            desc_ms[DESC_MS_MOST];
static size_t             desc_ms_length;
static uint8_t            desc_bos[DESC_BOS];

// =============================================================================
// Helpers
// =============================================================================

static uint8_t *desc_put(uint8_t *to, const uint8_t *from, size_t length)
{
    memcpy(to, from, length);
    return to + length;
}

static void desc_init_xbox360(uint8_t count)
{
    const uint16_t config   = (uint16_t)(TUD_CONFIG_DESC_LEN + count * DESC_XBOX360_PAD + DESC_MOUSE);
    const uint8_t  header[] = {CONFIG(count + 1, config, 0)};
    const uint8_t  mouse[]  = {
        INTERFACE(count, 1, TUSB_CLASS_HID, 0, 0),
        HID(0x0111, MOUSE_REPORTS),
        ENDPOINT(0x80 | (count + 1), 8, 4),
    };
    TU_VERIFY_STATIC(sizeof mouse == DESC_MOUSE, "the mouse's length");
    uint8_t *to = desc_put(desc_xbox360, header, sizeof header);
    to          = desc_put(to, XBOX360_PADS, (size_t)count * DESC_XBOX360_PAD);
    desc_put(to, mouse, sizeof mouse);

    // Each controller is a function of its own. Windows knows a mouse by itself.
    const uint16_t functions =
        (uint16_t)(DESC_MS_CONFIG_HEADER + count * (DESC_MS_FUNCTION + DESC_MS_COMPATIBLE_ID));
    const uint16_t total =
        (uint16_t)(DESC_MS_HEADER + functions);
    static const uint8_t COMPATIBLE_ID[DESC_MS_COMPATIBLE_ID] = {
        U16_TO_U8S_LE(DESC_MS_COMPATIBLE_ID), U16_TO_U8S_LE(MS_OS_20_FEATURE_COMPATBLE_ID),
        'X', 'U', 'S', 'B', '1', '0'};
    const uint8_t set[] = {U16_TO_U8S_LE(DESC_MS_HEADER), U16_TO_U8S_LE(MS_OS_20_SET_HEADER_DESCRIPTOR),
                           U32_TO_U8S_LE(0x06030000), U16_TO_U8S_LE(total)}; // Windows 8.1 on
    uint8_t *at = desc_put(desc_ms, set, sizeof set);
    const uint8_t subset[] = {U16_TO_U8S_LE(DESC_MS_CONFIG_HEADER),
                              U16_TO_U8S_LE(MS_OS_20_SUBSET_HEADER_CONFIGURATION), 0, 0,
                              U16_TO_U8S_LE(functions)};
    at = desc_put(at, subset, sizeof subset);
    for (uint8_t i = 0; i < count; i++) {
        const uint8_t function[] = {U16_TO_U8S_LE(DESC_MS_FUNCTION),
                                    U16_TO_U8S_LE(MS_OS_20_SUBSET_HEADER_FUNCTION), i, 0,
                                    U16_TO_U8S_LE(DESC_MS_FUNCTION + DESC_MS_COMPATIBLE_ID)};
        at = desc_put(at, function, sizeof function);
        at = desc_put(at, COMPATIBLE_ID, sizeof COMPATIBLE_ID);
    }
    desc_ms_length = (size_t)(at - desc_ms);

    const uint8_t bos[] = {TUD_BOS_DESCRIPTOR(DESC_BOS, 1),
                           TUD_BOS_MS_OS_20_DESCRIPTOR(total, CONSOLE_DESC_MS_REQUEST)};
    TU_VERIFY_STATIC(sizeof bos == DESC_BOS, "BOS length");
    memcpy(desc_bos, bos, sizeof bos);
    desc_device.bcdDevice = (uint16_t)(desc_device.bcdDevice + count);
    if (count == 1) {
        desc_device.iProduct = DESC_FIRST_PLAYER;
    }
}

// =============================================================================
// Public API
// =============================================================================

void console_desc_init(const console_kinds_t *kinds)
{
    desc_kinds  = *kinds;
    desc_device = DEVICES[kinds->kind];
    if (kinds->kind == CONSOLE_KIND_XBOX360) {
        desc_init_xbox360(kinds->count);
    }
}

const uint8_t *console_desc_device(void)
{
    return (const uint8_t *)&desc_device;
}

const uint8_t *console_desc_configuration(void)
{
    switch (desc_kinds.kind) {
    case CONSOLE_KIND_XBOX360:
        return desc_xbox360;
    case CONSOLE_KIND_DUALSHOCK3:
        return DUALSHOCK3_CONFIG;
    case CONSOLE_KIND_GAMECUBE:
        return GAMECUBE_CONFIG;
    case CONSOLE_KIND_XBOX:
        return XBOX_CONFIG;
    default:
        return PS_CLASSIC_CONFIG;
    }
}

const char *console_desc_string(uint8_t index)
{
    if (desc_kinds.kind == CONSOLE_KIND_XBOX360 && index >= DESC_FIRST_PLAYER &&
        index < DESC_FIRST_PLAYER + CONSOLE_KINDS_PADS) {
        return PLAYERS[index - DESC_FIRST_PLAYER];
    }
    return index >= 1 && index <= 3 ? STRINGS[desc_kinds.kind][index - 1] : NULL;
}

const uint8_t *console_desc_reports(uint8_t index, size_t *length)
{
    switch (desc_kinds.kind) {
    case CONSOLE_KIND_XBOX360:
        *length = index == desc_kinds.count ? sizeof MOUSE_REPORTS : 0;
        return index == desc_kinds.count ? MOUSE_REPORTS : NULL;
    case CONSOLE_KIND_DUALSHOCK3:
        *length = sizeof DUALSHOCK3_REPORTS;
        return DUALSHOCK3_REPORTS;
    case CONSOLE_KIND_GAMECUBE:
        *length = sizeof GAMECUBE_REPORTS;
        return GAMECUBE_REPORTS;
    case CONSOLE_KIND_PS_CLASSIC:
        *length = sizeof PS_CLASSIC_REPORTS;
        return PS_CLASSIC_REPORTS;
    default:
        *length = 0;
        return NULL;
    }
}

const uint8_t *console_desc_bos(void)
{
    return desc_kinds.kind == CONSOLE_KIND_XBOX360 ? desc_bos : NULL;
}

const uint8_t *console_desc_ms_os_20(size_t *length)
{
    *length = desc_ms_length;
    return desc_kinds.kind == CONSOLE_KIND_XBOX360 ? desc_ms : NULL;
}
