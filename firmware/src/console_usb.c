/*
 * Controllers for a game console on one USB device. See console_usb.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_usb.h"

#include <string.h>

#include "console_desc.h"
#include "pad_usb.h"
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

// One Pro Controller: IN endpoint first, as on the real one.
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

// What an original Xbox asks its controller (GP2040-CE, xid_gamepad.h).
static const uint8_t XBOX_DESCRIPTOR[] = {
    0x10, 0x42, 0x00, 0x01, 0x01, 0x02, 0x14, 0x06,
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
};
static const uint8_t XBOX_INPUTS[] = {
    0x00, 0x14, 0xFF, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
};
static const uint8_t XBOX_OUTPUTS[] = {0x00, 0x06, 0xFF, 0xFF, 0xFF, 0xFF};
// clang-format on

// What a PlayStation 3 asks a DualShock 3 (GP2040-CE, PS3Driver.cpp): the
// starts of answers that are 64 bytes, zeros after them.
enum { DUALSHOCK3_ANSWER = 64 };
static const uint8_t DUALSHOCK3_01[] = {
    0x00, 0x01, 0x04, 0x01, 0x03, 0x0C, 0x01, 0x02, 0x18, 0x18, 0x18, 0x18, 0x09, 0x0A, 0x10,
    0x11, 0x12, 0x13, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x02, 0x02, 0x02, 0x02, 0x00, 0x00,
    0x00, 0x04, 0x04, 0x04, 0x04, 0x00, 0x00, 0x04, 0x00, 0x01, 0x02, 0x07, 0x00, 0x17,
};
static const uint8_t DUALSHOCK3_EF[] = {
    0x00, 0xEF, 0x04, 0x01, 0x03, 0x03, 0x01, 0xA0, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0x01, 0xFF, 0x01, 0xFF, 0x01, 0xFF, 0x01,
    0xFF, 0x01, 0xFF, 0x01, 0xFF, 0x01, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06,
};
static const uint8_t DUALSHOCK3_F7[] = {0x01, 0x00, 0x02, 0x01, 0xF8, 0x02,
                                        0xE2, 0x01, 0x05, 0xFF, 0x04, 0x03};
enum {
    DUALSHOCK3_PAGE      = 0xA0, // of its calibration, until the console picks one
    DUALSHOCK3_PAGE_AT   = 7,    // in the answers
    DUALSHOCK3_PAGE_SENT = 6,    // in the console's report, without its ID
};

// The player lights of a Switch for players 1 to 4; none first.
static const uint8_t CONSOLE_USB_LIGHTS[] = {0x0, 0x1, 0x3, 0x7, 0xF};

// =============================================================================
// State
// =============================================================================

static console_kinds_t             console_usb_kinds;
static pro_pad_t                   console_usb_pads[CONSOLE_USB_PADS];
static uint32_t                    console_usb_heard_ms[CONSOLE_USB_PADS]; // from the console
static const console_usb_events_t *console_usb_events;
static uint8_t console_usb_config[CONSOLE_USB_CONFIG]; // with as many controllers as there are

// The other kinds'.
static console_wants_t console_usb_wants[CONSOLE_USB_PADS];
static uint8_t         console_usb_taken; // the host has read a report: bit per controller
static uint8_t         console_usb_last[CONSOLE_USB_PADS][CONSOLE_KINDS_REPORT_SIZE];
static size_t          console_usb_length;
static uint8_t         console_usb_page = DUALSHOCK3_PAGE;
static uint8_t         console_usb_mouse_held[CONSOLE_USB_PADS]; // the buttons, by player
static uint8_t         console_usb_mouse_sent;                   // ...and as the host has them

// =============================================================================
// Helpers
// =============================================================================

static bool console_usb_is_pro(void)
{
    return console_usb_kinds.kind == CONSOLE_KIND_PRO;
}

static void console_usb_reset(void)
{
    memset(console_usb_wants, 0, sizeof console_usb_wants);
    console_usb_taken = 0;
    console_usb_page  = DUALSHOCK3_PAGE;
    console_usb_mouse_sent = 0;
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

// The controllers of USB interface `index`: one each, or all.
static uint8_t console_usb_pads_of(uint8_t index)
{
    return console_usb_kinds.kind == CONSOLE_KIND_GAMECUBE
        ? (uint8_t)((1u << console_usb_kinds.count) - 1)
        : (uint8_t)(1u << index);
}

// Whether USB interface `index` is the mouse, not a controller.
static bool console_usb_is_mouse(uint8_t index)
{
    return index >= console_kinds_interfaces(&console_usb_kinds);
}

static void console_usb_on_sent(uint8_t index)
{
    if (console_usb_is_mouse(index)) {
        return;
    }
    uint8_t pads = console_usb_pads_of(index);
    console_usb_taken |= pads;
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        if ((pads >> i & 1) != 0 && console_usb_events->on_sent != NULL) {
            console_usb_events->on_sent(i);
        }
    }
}

static void console_usb_on_output(uint8_t index, bool control, uint8_t type, uint8_t id,
                                  const uint8_t *report, size_t length)
{
    if (console_usb_is_mouse(index)) {
        return;
    }
    if (control && type == HID_REPORT_TYPE_FEATURE) {
        if (id == 0xEF && length > DUALSHOCK3_PAGE_SENT) {
            // With its ID in front it's one further on.
            console_usb_page = report[DUALSHOCK3_PAGE_SENT + (report[0] == 0xEF ? 1 : 0)];
        }
        return;
    }
    console_kinds_output(console_usb_kinds.kind, index, report, length, control,
                         console_usb_wants);
}

// What a PlayStation 3 asks a DualShock 3 before it takes its reports.
static size_t console_usb_dualshock3(uint8_t id, uint8_t *answer)
{
    // As if paired with this very console, by addresses of our own.
    uint8_t address[PRO_PAD_ADDRESS_LEN];
    console_usb_address(0, address);
    memset(answer, 0, DUALSHOCK3_ANSWER);
    switch (id) {
    case 0x01:
        memcpy(answer, DUALSHOCK3_01, sizeof DUALSHOCK3_01);
        break;
    case 0xF2: // its address from byte 4, the console's from byte 11
        answer[0] = 0xF2;
        answer[1] = 0xFF;
        answer[2] = 0xFF;
        memcpy(&answer[4], address, sizeof address);
        memcpy(&answer[11], address, sizeof address);
        answer[16] ^= 0x04;
        break;
    case 0xF5:
        memcpy(&answer[2], address, sizeof address);
        answer[7] ^= 0x04;
        break;
    case 0xEF:
        memcpy(answer, DUALSHOCK3_EF, sizeof DUALSHOCK3_EF);
        answer[DUALSHOCK3_PAGE_AT] = console_usb_page;
        break;
    case 0xF8:
        memcpy(answer, DUALSHOCK3_EF, sizeof DUALSHOCK3_EF);
        answer[1]                  = 0x02;
        answer[2]                  = 0x00;
        answer[3]                  = 0x00;
        answer[DUALSHOCK3_PAGE_AT] = console_usb_page;
        break;
    case 0xF7:
        memcpy(answer, DUALSHOCK3_F7, sizeof DUALSHOCK3_F7);
        break;
    default:
        return 0;
    }
    return DUALSHOCK3_ANSWER;
}

static size_t console_usb_on_asked(uint8_t index, uint8_t type, uint8_t id, uint8_t *answer)
{
    if (console_usb_is_mouse(index)) {
        return 0;
    }
    if (type == HID_REPORT_TYPE_INPUT) {
        memcpy(answer, console_usb_last[index], console_usb_length);
        return console_usb_length;
    }
    return type == HID_REPORT_TYPE_FEATURE && console_usb_kinds.kind == CONSOLE_KIND_DUALSHOCK3
        ? console_usb_dualshock3(id, answer)
        : 0;
}

static const pad_usb_events_t CONSOLE_USB_OTHERS = {
    .on_sent   = &console_usb_on_sent,
    .on_output = &console_usb_on_output,
    .on_asked  = &console_usb_on_asked,
    .reports   = &console_desc_reports,
};

// The mouse says something only when it moves or a button changes.
static void console_usb_mouse_task(void)
{
    const uint8_t index = console_usb_kinds.count;
    if (console_usb_kinds.kind != CONSOLE_KIND_XBOX360 || console_usb_events->on_mouse == NULL ||
        !pad_usb_ready(index)) {
        return;
    }
    uint8_t held = 0;
    for (size_t i = 0; i < CONSOLE_USB_PADS; i++) {
        held |= console_usb_mouse_held[i];
    }
    int16_t x, y;
    int8_t  wheel;
    bool    moved = console_usb_events->on_mouse(&x, &y, &wheel);
    if (!moved && held == console_usb_mouse_sent) {
        return;
    }
    const uint8_t report[] = {held, U16_TO_U8S_LE((uint16_t)x), U16_TO_U8S_LE((uint16_t)y),
                              (uint8_t)wheel};
    pad_usb_send(index, report, sizeof report);
    console_usb_mouse_sent = held;
}

// Every kind but the Pro Controller: a report whenever the last has gone.
static void console_usb_others_task(void)
{
    // The host sleeps, starts again, or is gone while the board has power from
    // elsewhere: it can't say that the rumble stops. The player lights stay.
    for (size_t i = 0; !tud_ready() && i < CONSOLE_USB_PADS; i++) {
        console_usb_wants[i].strong = 0;
        console_usb_wants[i].weak   = 0;
    }
    for (uint8_t i = 0; i < console_kinds_interfaces(&console_usb_kinds); i++) {
        if (!pad_usb_ready(i)) {
            continue;
        }
        pro_pad_state_t states[CONSOLE_USB_PADS] = {0};
        uint8_t         pads = console_usb_pads_of(i), used = 0;
        for (uint8_t pad = 0; pad < CONSOLE_USB_PADS; pad++) {
            states[pad] = PRO_PAD_NEUTRAL;
            if ((pads >> pad & 1) != 0 && console_usb_events->on_load != NULL &&
                console_usb_events->on_load(pad, &states[pad])) {
                used |= (uint8_t)(1u << pad);
            }
            if ((pads >> pad & 1) != 0) {
                console_usb_mouse_held[pad] =
                    (uint8_t)(states[pad].buttons >> PRO_PAD_MOUSE_SHIFT & 3);
            }
        }
        console_usb_length = console_kinds_report(console_usb_kinds.kind, i, states, used,
                                                  console_usb_last[i]);
        pad_usb_send(i, console_usb_last[i], console_usb_length);
    }
    console_usb_mouse_task();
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
    for (size_t i = 0; console_usb_is_pro() && i < console_usb_kinds.count; i++) {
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

void console_usb_init(const console_kinds_t *kinds, const console_usb_events_t *events)
{
    console_usb_kinds  = *kinds;
    console_usb_events = events;
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        uint8_t address[PRO_PAD_ADDRESS_LEN];
        console_usb_address(i, address);
        pro_pad_init(&console_usb_pads[i], address, kinds->colours[i]);
    }
    if (!console_usb_is_pro()) {
        console_desc_init(kinds);
        pad_usb_init(&CONSOLE_USB_OTHERS);
        return;
    }
    // The configuration of four, cut to as many as there are.
    uint16_t length = (uint16_t)(TUD_CONFIG_DESC_LEN + kinds->count * CONSOLE_USB_PAD_LEN);
    memcpy(console_usb_config, CONSOLE_USB_CONFIGURATION, length);
    console_usb_config[2] = TU_U16_LOW(length);
    console_usb_config[3] = TU_U16_HIGH(length);
    console_usb_config[4] = kinds->count;
}

void console_usb_task(void)
{
    tud_task();
    if (!console_usb_is_pro()) {
        console_usb_others_task();
        return;
    }
    uint32_t now_ms = to_ms_since_boot(get_absolute_time());
    for (uint8_t i = 0; i < console_usb_kinds.count; i++) {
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

bool console_usb_rumble(uint8_t pad, uint8_t rumble[PRO_RUMBLE_SIZE], uint8_t motors[2])
{
    motors[0]    = console_usb_wants[pad].strong;
    motors[1]    = console_usb_wants[pad].weak;
    bool rumbles = pro_rumble_read(&console_usb_pads[pad].rumble, rumble);
    return rumbles || motors[0] != 0 || motors[1] != 0;
}

uint8_t console_usb_lights(uint8_t pad)
{
    return console_usb_is_pro() ? console_usb_pads[pad].lights
                                : CONSOLE_USB_LIGHTS[console_usb_wants[pad].player];
}

bool console_usb_in_use(uint8_t pad)
{
    return pad < CONSOLE_USB_PADS &&
        (console_usb_pads[pad].streaming || (console_usb_taken >> pad & 1) != 0);
}

const uint8_t *console_usb_device_descriptor(void)
{
    return console_usb_is_pro() ? (const uint8_t *)&CONSOLE_USB_DEVICE : console_desc_device();
}

const uint8_t *console_usb_configuration(void)
{
    return console_usb_is_pro() ? console_usb_config : console_desc_configuration();
}

const uint8_t *console_usb_bos(void)
{
    return console_usb_is_pro() ? NULL : console_desc_bos();
}

bool console_usb_vendor_request(uint8_t rhport, uint8_t stage,
                                const tusb_control_request_t *request)
{
    const uint8_t *answer = NULL;
    size_t         length = 0;
    if (console_usb_kinds.kind == CONSOLE_KIND_XBOX360 &&
        request->bRequest == CONSOLE_DESC_MS_REQUEST && request->wIndex == 7) {
        answer = console_desc_ms_os_20(&length);
    } else if (console_usb_kinds.kind == CONSOLE_KIND_XBOX && request->bmRequestType == 0xC1) {
        if (request->bRequest == 0x06 && request->wValue == 0x4200) {
            answer = XBOX_DESCRIPTOR;
            length = sizeof XBOX_DESCRIPTOR;
        } else if (request->bRequest == 0x01 && request->wValue == 0x0100) {
            answer = XBOX_INPUTS;
            length = sizeof XBOX_INPUTS;
        } else if (request->bRequest == 0x01 && request->wValue == 0x0200) {
            answer = XBOX_OUTPUTS;
            length = sizeof XBOX_OUTPUTS;
        }
    }
    if (answer == NULL) {
        return false;
    }
    return stage != CONTROL_STAGE_SETUP ||
        tud_control_xfer(rhport, request, (void *)(uintptr_t)answer, (uint16_t)length);
}

const uint16_t *console_usb_string(uint8_t index)
{
    static uint16_t descriptor[1 + CONSOLE_USB_MAX_STRING];
    size_t          length = 0;
    const char     *text   = NULL;
    if (console_usb_is_pro()) {
        text = index >= 1 && index <= TU_ARRAY_SIZE(CONSOLE_USB_STRINGS)
            ? CONSOLE_USB_STRINGS[index - 1]
            : NULL;
    } else {
        text = console_desc_string(index);
    }
    if (index == 0) {
        descriptor[1] = 0x0409; // US English
        length        = 1;
    } else if (text != NULL) {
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
