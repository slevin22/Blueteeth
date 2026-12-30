/*
 * Four wired Pro Controllers on one USB device. See console_usb.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_usb.h"

#include <string.h>

#include "pico/time.h"
#include "pico/unique_id.h"
#include "tusb.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    // The wired Pro Controller's own (research §3.1): a console takes no other.
    CONSOLE_USB_VENDOR_ID  = 0x057E,
    CONSOLE_USB_PRODUCT_ID = 0x2009,
    CONSOLE_USB_VERSION    = 0x0210,

    CONSOLE_USB_POLL_MS  = 8,
    CONSOLE_USB_POWER_MA = 500,
    CONSOLE_USB_PAD_LEN  = 9 + 9 + 7 + 7, // interface, HID, two endpoints
    CONSOLE_USB_CONFIG   = TUD_CONFIG_DESC_LEN + CONSOLE_USB_PADS * CONSOLE_USB_PAD_LEN,

    CONSOLE_USB_MAX_STRING = 32,

    // A console that rumbles says so many times a second.
    CONSOLE_USB_RUMBLE_MS = 500,
};
TU_VERIFY_STATIC(CFG_TUD_HID == CONSOLE_USB_PADS, "one HID interface per controller");

// Nintendo's block, as the controllers it takes the place of; the rest is
// from the board's own ID.
static const uint8_t CONSOLE_USB_ADDRESS_START[3] = {0x7C, 0xBB, 0x8A};

// Grip colours, so the console's pictures tell the four apart.
static const uint8_t CONSOLE_USB_COLOURS[CONSOLE_USB_PADS][3] = {
    {0x00, 0x89, 0xEB}, // blue
    {0xE6, 0x39, 0x46}, // red
    {0xF6, 0xC9, 0x45}, // yellow
    {0x2E, 0xCC, 0x71}, // green
};

static const tusb_desc_device_t CONSOLE_USB_DEVICE = {
    .bLength            = sizeof(tusb_desc_device_t),
    .bDescriptorType    = TUSB_DESC_DEVICE,
    .bcdUSB             = 0x0200,
    .bMaxPacketSize0    = CFG_TUD_ENDPOINT0_SIZE,
    .idVendor           = CONSOLE_USB_VENDOR_ID,
    .idProduct          = CONSOLE_USB_PRODUCT_ID,
    .bcdDevice          = CONSOLE_USB_VERSION,
    .iManufacturer      = 1,
    .iProduct           = 2,
    .iSerialNumber      = 3,
    .bNumConfigurations = 1,
};

static const char *const CONSOLE_USB_STRINGS[] = {"Nintendo Co., Ltd.", "Pro Controller",
                                                  "000000000001"};

// The wired Pro Controller's report descriptor, byte for byte (research §3.1,
// [TK-DESC]). Its layout of 0x30 isn't what the controller sends; the console
// goes by the ID.
// clang-format off
static const uint8_t CONSOLE_USB_REPORTS[] = {
    0x05, 0x01, 0x15, 0x00, 0x09, 0x04, 0xA1, 0x01, // joystick
    0x85, 0x30, 0x05, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x0A, // input 0x30: buttons 1-10
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0A, 0x55, 0x00, 0x65, 0x00, 0x81, 0x02,
    0x05, 0x09, 0x19, 0x0B, 0x29, 0x0E, 0x15, 0x00, 0x25, 0x01, // buttons 11-14
    0x75, 0x01, 0x95, 0x04, 0x81, 0x02,
    0x75, 0x01, 0x95, 0x02, 0x81, 0x03,
    0x0B, 0x01, 0x00, 0x01, 0x00, 0xA1, 0x00, // four 16-bit axes
    0x0B, 0x30, 0x00, 0x01, 0x00, 0x0B, 0x31, 0x00, 0x01, 0x00,
    0x0B, 0x32, 0x00, 0x01, 0x00, 0x0B, 0x35, 0x00, 0x01, 0x00,
    0x15, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x04, 0x81, 0x02,
    0xC0,
    0x0B, 0x39, 0x00, 0x01, 0x00, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3B, 0x01, // hat
    0x65, 0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x02,
    0x05, 0x09, 0x19, 0x0F, 0x29, 0x12, 0x15, 0x00, 0x25, 0x01, // buttons 15-18
    0x75, 0x01, 0x95, 0x04, 0x81, 0x02,
    0x75, 0x08, 0x95, 0x34, 0x81, 0x03,
    0x06, 0x00, 0xFF, // vendor data from here
    0x85, 0x21, 0x09, 0x01, 0x75, 0x08, 0x95, 0x3F, 0x81, 0x03, // input 0x21
    0x85, 0x81, 0x09, 0x02, 0x75, 0x08, 0x95, 0x3F, 0x81, 0x03, // input 0x81
    0x85, 0x01, 0x09, 0x03, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, // output 0x01
    0x85, 0x10, 0x09, 0x04, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, // output 0x10
    0x85, 0x80, 0x09, 0x05, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, // output 0x80
    0x85, 0x82, 0x09, 0x06, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, // output 0x82
    0xC0,
};
TU_VERIFY_STATIC(sizeof CONSOLE_USB_REPORTS == 203, "the real descriptor's length");

// One controller: IN endpoint first, as on the real one.
#define CONSOLE_USB_PAD(n)                                                                  \
    9, TUSB_DESC_INTERFACE, (n), 0, 2, TUSB_CLASS_HID, 0, 0, 0,                             \
    9, HID_DESC_TYPE_HID, U16_TO_U8S_LE(0x0111), 0, 1, HID_DESC_TYPE_REPORT,                \
    U16_TO_U8S_LE(sizeof CONSOLE_USB_REPORTS),                                              \
    7, TUSB_DESC_ENDPOINT, 0x80 | ((n) + 1), TUSB_XFER_INTERRUPT,                           \
    U16_TO_U8S_LE(PRO_PAD_REPORT_SIZE), CONSOLE_USB_POLL_MS,                                \
    7, TUSB_DESC_ENDPOINT, (n) + 1, TUSB_XFER_INTERRUPT,                                    \
    U16_TO_U8S_LE(PRO_PAD_REPORT_SIZE), CONSOLE_USB_POLL_MS

static const uint8_t CONSOLE_USB_CONFIGURATION[] = {
    TUD_CONFIG_DESCRIPTOR(1, CONSOLE_USB_PADS, 0, CONSOLE_USB_CONFIG,
                          TUSB_DESC_CONFIG_ATT_REMOTE_WAKEUP, CONSOLE_USB_POWER_MA),
    CONSOLE_USB_PAD(0),
    CONSOLE_USB_PAD(1),
    CONSOLE_USB_PAD(2),
    CONSOLE_USB_PAD(3),
};
TU_VERIFY_STATIC(sizeof CONSOLE_USB_CONFIGURATION == CONSOLE_USB_CONFIG, "configuration length");
// clang-format on

// =============================================================================
// State
// =============================================================================

static pro_pad_t                   console_usb_pads[CONSOLE_USB_PADS];
static uint32_t                    console_usb_heard_ms[CONSOLE_USB_PADS]; // from the console
static const console_usb_events_t *console_usb_events;

// =============================================================================
// Helpers
// =============================================================================

static void console_usb_reset(void)
{
    for (size_t i = 0; i < CONSOLE_USB_PADS; i++) {
        pro_pad_reset(&console_usb_pads[i]);
    }
}

// The same after every start, so the console knows the controllers again. The
// last two bits tell the four apart.
static void console_usb_address(uint8_t pad, uint8_t address[PRO_PAD_ADDRESS_LEN])
{
    pico_unique_board_id_t id;
    pico_get_unique_board_id(&id);
    uint32_t hash = 2166136261u; // FNV-1a
    for (size_t i = 0; i < sizeof id.id; i++) {
        hash = (hash ^ id.id[i]) * 16777619u;
    }
    memcpy(address, CONSOLE_USB_ADDRESS_START, sizeof CONSOLE_USB_ADDRESS_START);
    address[3] = (uint8_t)(hash >> 16);
    address[4] = (uint8_t)(hash >> 8);
    address[5] = (uint8_t)((hash & 0xFC) | pad);
}

// =============================================================================
// TinyUSB callbacks (run from tud_task(); must not block)
// =============================================================================

const uint8_t *tud_hid_descriptor_report_cb(uint8_t instance)
{
    (void)instance;
    return CONSOLE_USB_REPORTS;
}

uint16_t tud_hid_get_report_cb(uint8_t instance, uint8_t id, hid_report_type_t type,
                               uint8_t *buffer, uint16_t length)
{
    (void)instance;
    (void)id;
    (void)type;
    (void)buffer;
    (void)length;
    return 0; // refused, as nothing asks for it
}

// Reports from the console: from the OUT endpoint `id` is 0 and the report
// starts with it; from the control endpoint TinyUSB has taken it off.
void tud_hid_set_report_cb(uint8_t instance, uint8_t id, hid_report_type_t type,
                           const uint8_t *buffer, uint16_t length)
{
    uint8_t report[PRO_PAD_REPORT_SIZE];
    size_t  start = id != 0 ? 1 : 0;
    if (instance >= CONSOLE_USB_PADS || type != HID_REPORT_TYPE_OUTPUT ||
        length > sizeof report - start) {
        return;
    }
    report[0] = id;
    memcpy(&report[start], buffer, length);
    if (console_usb_events->on_report != NULL) {
        console_usb_events->on_report(instance, report, start + length);
    }
    console_usb_heard_ms[instance] = to_ms_since_boot(get_absolute_time());
    pro_pad_on_output(&console_usb_pads[instance], report, start + length);
}

void tud_hid_report_complete_cb(uint8_t instance, const uint8_t *report, uint16_t length)
{
    (void)report;
    (void)length;
    if (instance < CONSOLE_USB_PADS && console_usb_events->on_sent != NULL) {
        console_usb_events->on_sent(instance);
    }
}

// Each controller says what it is once, unasked: the adapters known to work
// with a Switch (switch-pico) do, and an answer too many does no harm.
void tud_mount_cb(void)
{
    static const uint8_t STATUS_ASKED[] = {0x80, 0x01}; // research §3.2
    console_usb_reset();
    for (size_t i = 0; i < CONSOLE_USB_PADS; i++) {
        pro_pad_on_output(&console_usb_pads[i], STATUS_ASKED, sizeof STATUS_ASKED);
    }
}

void tud_umount_cb(void)
{
    console_usb_reset();
}

// =============================================================================
// Public API
// =============================================================================

void console_usb_init(const console_usb_events_t *events)
{
    console_usb_events = events;
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        uint8_t address[PRO_PAD_ADDRESS_LEN];
        console_usb_address(i, address);
        pro_pad_init(&console_usb_pads[i], address, CONSOLE_USB_COLOURS[i]);
    }
}

void console_usb_task(void)
{
    tud_task();
    uint32_t now_ms = to_ms_since_boot(get_absolute_time());
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        uint8_t report[PRO_PAD_REPORT_SIZE];
        if (now_ms - console_usb_heard_ms[i] >= CONSOLE_USB_RUMBLE_MS) {
            pro_rumble_init(&console_usb_pads[i].rumble);
        }
        if (!tud_hid_n_ready(i)) {
            continue;
        }
        // An answer carries the controls as they were last loaded, so a press
        // isn't used up on one.
        if (console_usb_events->on_load != NULL && console_usb_pads[i].reply_count == 0) {
            console_usb_events->on_load(i, &console_usb_pads[i].state);
        }
        if (pro_pad_next_report(&console_usb_pads[i], now_ms, report)) {
            tud_hid_n_report(i, 0, report, sizeof report); // the ID is its first byte
        }
    }
}

void console_usb_set_state(uint8_t pad, const pro_pad_state_t *state)
{
    if (pad < CONSOLE_USB_PADS) {
        console_usb_pads[pad].state = *state;
    }
}

bool console_usb_rumble(uint8_t pad, uint8_t rumble[PRO_RUMBLE_SIZE])
{
    return pro_rumble_read(&console_usb_pads[pad].rumble, rumble);
}

uint8_t console_usb_lights(uint8_t pad)
{
    return console_usb_pads[pad].lights;
}

bool console_usb_in_use(uint8_t pad)
{
    return pad < CONSOLE_USB_PADS && console_usb_pads[pad].streaming;
}

const uint8_t *console_usb_device_descriptor(void)
{
    return (const uint8_t *)&CONSOLE_USB_DEVICE;
}

const uint8_t *console_usb_configuration(void)
{
    return CONSOLE_USB_CONFIGURATION;
}

const uint16_t *console_usb_string(uint8_t index)
{
    static uint16_t descriptor[1 + CONSOLE_USB_MAX_STRING];
    size_t          length = 0;
    if (index == 0) {
        descriptor[1] = 0x0409; // US English
        length        = 1;
    } else if (index <= TU_ARRAY_SIZE(CONSOLE_USB_STRINGS)) {
        const char *text = CONSOLE_USB_STRINGS[index - 1];
        while (length < CONSOLE_USB_MAX_STRING && text[length] != '\0') {
            descriptor[1 + length] = (uint8_t)text[length];
            length++;
        }
    } else {
        return NULL;
    }
    descriptor[0] = (uint16_t)((TUSB_DESC_STRING << 8) | (2 * length + 2));
    return descriptor;
}
