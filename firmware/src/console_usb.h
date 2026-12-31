/*
 * The USB port as up to four controllers on one device, for a game console
 * (docs/console-usb-plan.md). For a Nintendo Switch they're wired Pro
 * Controllers: pro_pad.c is each of them, and this gives them their
 * descriptors and moves their reports. The other kinds are in
 * console_kinds.h, console_desc.h and pad_usb.h.
 *
 * Everything runs from console_usb_task().
 */

#ifndef CONSOLE_USB_H
#define CONSOLE_USB_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "console_kinds.h"
#include "pro_pad.h"
#include "tusb.h"

enum { CONSOLE_USB_PADS = CONSOLE_KINDS_PADS };

// What the image does about each controller; any may be NULL.
typedef struct {
    // Every report the console sends it, before it's answered.
    void (*on_report)(uint8_t pad, const uint8_t *report, size_t length);
    // Fills in what the player holds, for the report about to be made. Returns
    // whether there is a player.
    bool (*on_load)(uint8_t pad, pro_pad_state_t *state);
    // The console has taken a report.
    void (*on_sent)(uint8_t pad);
    // How far the mouse beside Xbox 360 controllers goes in the report about
    // to be made. False if it doesn't.
    bool (*on_mouse)(int16_t *x, int16_t *y, int8_t *wheel);
} console_usb_events_t;

// Gets the controllers ready, as `kinds` says; the caller starts TinyUSB after
// it. `events` must stay.
void console_usb_init(const console_kinds_t *kinds, const console_usb_events_t *events);

// Services USB. Call as often as possible, and never less than every few ms.
void console_usb_task(void);

// What the player of `pad` (0 to 3) holds from now on, without on_load.
void console_usb_set_state(uint8_t pad, const pro_pad_state_t *state);

// What the console wants of `pad`: its motors at the strongest since the last
// call (false: still), and its player lights as a Switch writes them. A Pro
// Controller's motors stop when the console says nothing for a while.
// `motors`, strong then weak, are the other kinds', whose `rumble` is still.
bool    console_usb_rumble(uint8_t pad, uint8_t rumble[PRO_RUMBLE_SIZE], uint8_t motors[2]);
uint8_t console_usb_lights(uint8_t pad);

// Whether the console has asked `pad` for its input.
bool console_usb_in_use(uint8_t pad);

// The descriptors, for the image's TinyUSB callbacks. An unknown string is
// NULL.
const uint8_t  *console_usb_device_descriptor(void);
const uint8_t  *console_usb_configuration(void);
const uint16_t *console_usb_string(uint8_t index);
const uint8_t  *console_usb_bos(void); // NULL: none

// A vendor request, from tud_vendor_control_xfer_cb. False to refuse it.
bool console_usb_vendor_request(uint8_t rhport, uint8_t stage,
                                const tusb_control_request_t *request);

#endif
