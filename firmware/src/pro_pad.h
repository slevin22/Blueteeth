/*
 * A wired Nintendo Switch Pro Controller's side of its USB protocol
 * (docs/console-usb-plan.md): the console's commands are answered here, and
 * its buttons and sticks are put in the reports the console reads.
 *
 * One pro_pad_t is one controller. No SDK headers, so host tests compile it;
 * console_usb.c gives it the USB side.
 *
 * Layouts and numbers: docs/research/controllers-nintendo.md §2.3, §2.4 and
 * §3.2, and the service's profile/switch/pro.rs, which does the same for a PC.
 */

#ifndef PRO_PAD_H
#define PRO_PAD_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pro_rumble.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PRO_PAD_REPORT_SIZE = 64, // every report either way, its ID included
    PRO_PAD_ADDRESS_LEN = 6,

    // A stick's centre and how far it goes each way: what the calibration
    // the console reads from the controller says.
    PRO_PAD_STICK_CENTRE = 0x800,
    PRO_PAD_STICK_REACH  = 0x600,

    // Motion, as the calibration the console reads says: an axis at 1 g.
    PRO_PAD_ONE_G = 0x1000,

    PRO_PAD_REPLIES = 8, // answers waiting to be read; more are dropped
};

// Buttons, as bits of pro_pad_state_t.buttons: report bytes 3 (the lowest), 4
// and 5.
#define PRO_PAD_Y       (1u << 0)
#define PRO_PAD_X       (1u << 1)
#define PRO_PAD_B       (1u << 2)
#define PRO_PAD_A       (1u << 3)
#define PRO_PAD_R       (1u << 6)
#define PRO_PAD_ZR      (1u << 7)
#define PRO_PAD_MINUS   (1u << 8)
#define PRO_PAD_PLUS    (1u << 9)
#define PRO_PAD_STICK_R (1u << 10)
#define PRO_PAD_STICK_L (1u << 11)
#define PRO_PAD_HOME    (1u << 12)
#define PRO_PAD_CAPTURE (1u << 13)
#define PRO_PAD_DOWN    (1u << 16)
#define PRO_PAD_UP      (1u << 17)
#define PRO_PAD_RIGHT   (1u << 18)
#define PRO_PAD_LEFT    (1u << 19)
#define PRO_PAD_L       (1u << 22)
#define PRO_PAD_ZL      (1u << 23)
// Two bits nothing but a Joy-Con uses: the left and right button of the mouse
// that a computer's controllers come with.
#define PRO_PAD_MOUSE_SHIFT 4

// =============================================================================
// Types
// =============================================================================

// What the player holds, and how it moves. Sticks are 12 bits, up and right
// the larger. Motion is as a Pro Controller has it: X to its top, Y to its
// left, Z up; 1 g is PRO_PAD_ONE_G, 1 deg/s is 13371 / 936.
typedef struct {
    uint32_t buttons;
    uint16_t left_x;
    uint16_t left_y;
    uint16_t right_x;
    uint16_t right_y;
    int16_t  accel[3];
    int16_t  gyro[3];
    uint8_t  triggers[2]; // how far, left first: only for what isn't a Pro Controller
} pro_pad_state_t;

typedef struct {
    uint8_t         address[PRO_PAD_ADDRESS_LEN]; // as written, first byte first
    uint8_t         grip_colour[3];               // red, green, blue
    pro_pad_state_t state;
    bool            wireless;  // over Bluetooth, on its battery
    bool            streaming; // the console asked for input
    bool            motion;    // ...and for motion in it
    uint8_t         lights;    // the player lights it set, as it wrote them
    pro_rumble_t    rumble;    // what it asked of the motors
    uint8_t         replies[PRO_PAD_REPLIES][PRO_PAD_REPORT_SIZE];
    uint8_t         reply_first;
    uint8_t         reply_count;
} pro_pad_t;

// =============================================================================
// Public API
// =============================================================================

// Nothing held, sticks centred, lying flat and still.
extern const pro_pad_state_t PRO_PAD_NEUTRAL;

void pro_pad_init(pro_pad_t *pad, const uint8_t address[PRO_PAD_ADDRESS_LEN],
                  const uint8_t grip_colour[3]);

// The console started over with it (USB reset, or unplugged): forgets what it
// had asked for. What the player holds stays.
void pro_pad_reset(pro_pad_t *pad);

// A report from the console, starting with its report ID. Anything malformed
// is dropped.
void pro_pad_on_output(pro_pad_t *pad, const uint8_t *report, size_t length);

// The next report for the console: an answer, else the controls once it asked
// for them. False if there is nothing to send. Counts as sent.
bool pro_pad_next_report(pro_pad_t *pad, uint32_t now_ms, uint8_t report[PRO_PAD_REPORT_SIZE]);

#endif
