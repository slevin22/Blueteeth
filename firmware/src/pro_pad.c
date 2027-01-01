/*
 * A wired Pro Controller's protocol. See pro_pad.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pro_pad.h"

#include <string.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    // Report IDs (research §2.1, §3.2).
    REPORT_RUMBLE_AND_SUB = 0x01, // from the console
    REPORT_RUMBLE         = 0x10, // from the console
    REPORT_USB_COMMAND    = 0x80, // from the console, over USB only
    REPORT_REPLY          = 0x21,
    REPORT_FULL           = 0x30,
    REPORT_USB_REPLY      = 0x81,

    // USB commands (research §3.2).
    USB_STATUS    = 0x01,
    USB_HANDSHAKE = 0x02,
    USB_BAUD_RATE = 0x03,
    USB_ONLY      = 0x04, // no time-out: send input from now on
    USB_TIMEOUT   = 0x05,

    // Subcommands (research §2.3).
    SUB_PAIRING     = 0x01,
    SUB_DEVICE_INFO = 0x02,
    SUB_INPUT_MODE  = 0x03,
    SUB_TRIGGERS    = 0x04,
    SUB_SHIPMENT    = 0x08,
    SUB_SPI_READ    = 0x10,
    SUB_NFC_CONFIG  = 0x21,
    SUB_NFC_STATE   = 0x22,
    SUB_LIGHTS_SET  = 0x30,
    SUB_LIGHTS_GET  = 0x31,
    SUB_HOME_LIGHT  = 0x38,
    SUB_MOTION      = 0x40,
    SUB_MOTION_SENS = 0x41,
    SUB_MOTION_READ = 0x43,
    SUB_VIBRATION   = 0x48,
    SUB_VOLTAGE     = 0x50,

    // Where things are in output 0x01.
    OUT_RUMBLE = 2, // and in 0x10
    OUT_SUB    = 10,
    OUT_ARGS   = 11,

    // ...and in 0x21 and 0x30.
    IN_TIMER   = 1,
    IN_POWER   = 2,
    IN_BUTTONS = 3,
    IN_LEFT    = 6,
    IN_RIGHT   = 9,
    IN_VIBRATE = 12,
    IN_MOTION  = 13, // 0x30: three samples of 12 bytes
    IN_ACK     = 13, // 0x21
    IN_ACK_SUB = 14,
    IN_DATA    = 15,

    TYPE_PRO         = 0x03,
    POWER_FULL_WIRED = 0x81, // battery full, a Pro Controller, powered
    POWER_FULL       = 0x80, // ...on its battery
    VIBRATOR_READY   = 0x09,
    SPI_READ_MAX     = 0x1D, // the most one read returns (research §2.5)
    TIMER_STEP_MS    = 5,
    MOTION_SAMPLES   = 3,
    MOTION_SIZE      = 12,
};

// Always set by a wired Pro Controller.
#define PRO_PAD_WIRED (1u << 15)

const pro_pad_state_t PRO_PAD_NEUTRAL = {
    .left_x  = PRO_PAD_STICK_CENTRE,
    .left_y  = PRO_PAD_STICK_CENTRE,
    .right_x = PRO_PAD_STICK_CENTRE,
    .right_y = PRO_PAD_STICK_CENTRE,
    .accel   = {0, 0, PRO_PAD_ONE_G},
};

// The parts of a Pro Controller's flash a console reads (research §2.5). What
// isn't here reads as erased (0xFF), user calibration too, so the console goes
// by the factory's.
typedef struct {
    uint16_t       address;
    uint8_t        length;
    const uint8_t *bytes;
} pro_pad_flash_t;

static const uint8_t FLASH_TYPE[]        = {TYPE_PRO, 0xA0};
static const uint8_t FLASH_HAS_COLOURS[] = {0x02}; // body, buttons and grips
// Accelerometer zero and 1 g x 4, gyroscope zero and scale; X, Y, Z of each.
static const uint8_t FLASH_MOTION[] = {
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x40, 0x00, 0x40,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3B, 0x34, 0x3B, 0x34, 0x3B, 0x34,
};
// Pairs of 12 bits. Left: above the centre, centre, below; right: centre,
// below, above.
static const uint8_t FLASH_STICKS[] = {
    0x00, 0x06, 0x60, 0x00, 0x08, 0x80, 0x00, 0x06, 0x60,
    0x00, 0x08, 0x80, 0x00, 0x06, 0x60, 0x00, 0x06, 0x60,
};
static const uint8_t FLASH_COLOURS[]        = {0x1B, 0x1B, 0x1D, 0xFF, 0xFF, 0xFF}; // body, buttons
static const uint8_t FLASH_MOTION_OFFSETS[] = {0x50, 0xFD, 0x00, 0x00, 0xC6, 0x0F};
// Dead zone and range, as a real controller has them; the same for both sticks.
static const uint8_t FLASH_STICK_PARAMETERS[] = {
    0x0F, 0x30, 0x61, 0xAE, 0x90, 0xD9, 0xD4, 0x14, 0x54,
    0x41, 0x15, 0x54, 0xC7, 0x79, 0x9C, 0x33, 0x36, 0x63,
};

static const pro_pad_flash_t FLASH[] = {
    {0x6012, sizeof FLASH_TYPE, FLASH_TYPE},
    {0x601B, sizeof FLASH_HAS_COLOURS, FLASH_HAS_COLOURS},
    {0x6020, sizeof FLASH_MOTION, FLASH_MOTION},
    {0x603D, sizeof FLASH_STICKS, FLASH_STICKS},
    {0x6050, sizeof FLASH_COLOURS, FLASH_COLOURS},
    {0x6080, sizeof FLASH_MOTION_OFFSETS, FLASH_MOTION_OFFSETS},
    {0x6086, sizeof FLASH_STICK_PARAMETERS, FLASH_STICK_PARAMETERS},
    {0x6098, sizeof FLASH_STICK_PARAMETERS, FLASH_STICK_PARAMETERS},
};

enum {
    FLASH_GRIPS     = 0x6056, // left and right grip colours, each pad's own
    FLASH_GRIPS_LEN = 6,
};

// =============================================================================
// Helpers
// =============================================================================

static uint8_t pro_pad_flash_byte(const pro_pad_t *pad, uint32_t address)
{
    if (address >= FLASH_GRIPS && address < FLASH_GRIPS + FLASH_GRIPS_LEN) {
        return pad->grip_colour[(address - FLASH_GRIPS) % 3];
    }
    for (size_t i = 0; i < sizeof FLASH / sizeof FLASH[0]; i++) {
        if (address >= FLASH[i].address && address - FLASH[i].address < FLASH[i].length) {
            return FLASH[i].bytes[address - FLASH[i].address];
        }
    }
    return 0xFF;
}

static void pro_pad_put_stick(uint8_t *out, uint16_t x, uint16_t y)
{
    out[0] = (uint8_t)x;
    out[1] = (uint8_t)(((x >> 8) & 0x0F) | ((y & 0x0F) << 4));
    out[2] = (uint8_t)(y >> 4);
}

// Bytes 1 to 12, the same in 0x21 and 0x30.
static void pro_pad_put_state(const pro_pad_t *pad, uint32_t now_ms, uint8_t *report)
{
    uint32_t buttons       = pad->state.buttons | (pad->wireless ? 0 : PRO_PAD_WIRED);
    report[IN_TIMER]       = (uint8_t)(now_ms / TIMER_STEP_MS);
    report[IN_POWER]       = pad->wireless ? POWER_FULL : POWER_FULL_WIRED;
    report[IN_BUTTONS]     = (uint8_t)buttons;
    report[IN_BUTTONS + 1] = (uint8_t)(buttons >> 8);
    report[IN_BUTTONS + 2] = (uint8_t)(buttons >> 16);
    pro_pad_put_stick(&report[IN_LEFT], pad->state.left_x, pad->state.left_y);
    pro_pad_put_stick(&report[IN_RIGHT], pad->state.right_x, pad->state.right_y);
    report[IN_VIBRATE] = VIBRATOR_READY;
}

// Room for one more answer, all zeros, or NULL.
static uint8_t *pro_pad_new_reply(pro_pad_t *pad)
{
    if (pad->reply_count == PRO_PAD_REPLIES) {
        return NULL;
    }
    uint8_t *reply = pad->replies[(pad->reply_first + pad->reply_count) % PRO_PAD_REPLIES];
    pad->reply_count++;
    memset(reply, 0, PRO_PAD_REPORT_SIZE);
    return reply;
}

static void pro_pad_on_usb_command(pro_pad_t *pad, uint8_t command)
{
    if (command == USB_ONLY) {
        pad->streaming = true;
        return;
    }
    if (command == USB_TIMEOUT) {
        pad->streaming = false;
        return;
    }
    if (command != USB_STATUS && command != USB_HANDSHAKE && command != USB_BAUD_RATE) {
        return;
    }
    uint8_t *reply = pro_pad_new_reply(pad);
    if (reply == NULL) {
        return;
    }
    reply[0] = REPORT_USB_REPLY;
    reply[1] = command;
    if (command == USB_STATUS) {
        reply[3] = TYPE_PRO;
        for (size_t i = 0; i < PRO_PAD_ADDRESS_LEN; i++) {
            reply[4 + i] = pad->address[PRO_PAD_ADDRESS_LEN - 1 - i];
        }
    }
}

// `args` has at least PRO_PAD_REPORT_SIZE - OUT_ARGS bytes, zeros past what
// the console sent.
static void pro_pad_on_subcommand(pro_pad_t *pad, uint8_t sub, const uint8_t *args)
{
    uint8_t *reply = pro_pad_new_reply(pad);
    if (reply == NULL) {
        return;
    }
    uint8_t *data     = &reply[IN_DATA];
    uint8_t  ack      = 0x80;
    reply[0]          = REPORT_REPLY;
    reply[IN_ACK_SUB] = sub;
    switch (sub) {
    case SUB_PAIRING:
        ack     = 0x81;
        data[0] = 0x03; // nothing more to pair
        break;
    case SUB_DEVICE_INFO:
        ack     = 0x82;
        data[0] = 0x03; // firmware 3.72, as the service's
        data[1] = 0x48;
        data[2] = TYPE_PRO;
        data[3] = 0x02;
        memcpy(&data[4], pad->address, PRO_PAD_ADDRESS_LEN);
        data[10] = 0x01;
        data[11] = 0x02; // colours are in flash
        break;
    case SUB_INPUT_MODE:
        pad->streaming = pad->streaming || args[0] == REPORT_FULL;
        break;
    case SUB_TRIGGERS:
        ack = 0x83;
        if (pad->wireless) {
            // L and R were held for 3 s, in 10 ms: what the pairing screen waits for.
            le_wr16(&data[0], 300);
            le_wr16(&data[2], 300);
        }
        break;
    case SUB_SPI_READ: {
        uint32_t address = le_rd32(args);
        uint8_t  length  = args[4] < SPI_READ_MAX ? args[4] : SPI_READ_MAX;
        ack              = 0x90;
        memcpy(data, args, 4);
        data[4] = length;
        for (uint8_t i = 0; i < length; i++) {
            data[5 + i] = pro_pad_flash_byte(pad, address + i);
        }
        break;
    }
    case SUB_LIGHTS_SET:
        pad->lights = args[0];
        break;
    case SUB_LIGHTS_GET:
        ack     = 0xB0;
        data[0] = pad->lights;
        break;
    case SUB_MOTION:
        pad->motion = args[0] == 1;
        break;
    case SUB_MOTION_READ:
        ack     = 0xC0;
        data[0] = args[0];
        data[1] = args[1];
        break;
    case SUB_VOLTAGE:
        ack = 0xD0;
        le_wr16(data, 0x0683); // a full battery
        break;
    case SUB_SHIPMENT:
    case SUB_NFC_CONFIG:
    case SUB_NFC_STATE:
    case SUB_HOME_LIGHT:
    case SUB_MOTION_SENS:
    case SUB_VIBRATION:
        break;
    default:
        data[0] = 0x03; // not something it does
        break;
    }
    reply[IN_ACK] = ack;
}

// =============================================================================
// Public API
// =============================================================================

void pro_pad_init(pro_pad_t *pad, const uint8_t address[PRO_PAD_ADDRESS_LEN],
                  const uint8_t grip_colour[3])
{
    memset(pad, 0, sizeof *pad);
    memcpy(pad->address, address, PRO_PAD_ADDRESS_LEN);
    memcpy(pad->grip_colour, grip_colour, 3);
    pad->state = PRO_PAD_NEUTRAL;
    pro_rumble_init(&pad->rumble);
}

void pro_pad_reset(pro_pad_t *pad)
{
    pad->streaming   = false;
    pad->motion      = false;
    pad->lights      = 0;
    pad->reply_first = 0;
    pad->reply_count = 0;
    pro_rumble_init(&pad->rumble);
}

void pro_pad_on_output(pro_pad_t *pad, const uint8_t *report, size_t length)
{
    if (length < 2 || length > PRO_PAD_REPORT_SIZE) {
        return;
    }
    if (report[0] == REPORT_USB_COMMAND) {
        pro_pad_on_usb_command(pad, report[1]);
        return;
    }
    bool rumbles = report[0] == REPORT_RUMBLE_AND_SUB || report[0] == REPORT_RUMBLE;
    if (rumbles && length >= OUT_RUMBLE + PRO_RUMBLE_SIZE) {
        pro_rumble_take(&pad->rumble, &report[OUT_RUMBLE]);
    }
    if (report[0] != REPORT_RUMBLE_AND_SUB || length <= OUT_SUB) {
        return;
    }
    uint8_t padded[PRO_PAD_REPORT_SIZE] = {0};
    memcpy(padded, report, length);
    pro_pad_on_subcommand(pad, padded[OUT_SUB], &padded[OUT_ARGS]);
}

bool pro_pad_next_report(pro_pad_t *pad, uint32_t now_ms, uint8_t report[PRO_PAD_REPORT_SIZE])
{
    if (pad->reply_count > 0) {
        memcpy(report, pad->replies[pad->reply_first], PRO_PAD_REPORT_SIZE);
        pad->reply_first = (uint8_t)((pad->reply_first + 1) % PRO_PAD_REPLIES);
        pad->reply_count--;
        if (report[0] == REPORT_REPLY) {
            pro_pad_put_state(pad, now_ms, report); // as it is now, not when asked
        }
        return true;
    }
    if (!pad->streaming) {
        return false;
    }
    memset(report, 0, PRO_PAD_REPORT_SIZE);
    report[0] = REPORT_FULL;
    pro_pad_put_state(pad, now_ms, report);
    if (pad->motion) {
        for (size_t i = 0; i < MOTION_SAMPLES; i++) {
            // The same three times: a newer one comes with the next report.
            uint8_t *sample = &report[IN_MOTION + i * MOTION_SIZE];
            for (size_t axis = 0; axis < 3; axis++) {
                le_wr16(&sample[2 * axis], (uint16_t)pad->state.accel[axis]);
                le_wr16(&sample[6 + 2 * axis], (uint16_t)pad->state.gyro[axis]);
            }
        }
    }
    return true;
}
