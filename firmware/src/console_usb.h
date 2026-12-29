/*
 * The USB port as four wired Pro Controllers on one device, for a Nintendo
 * Switch (docs/console-usb-plan.md). pro_pad.c is each controller; this gives
 * them their descriptors and moves their reports.
 *
 * Everything runs from console_usb_task(), in the main loop.
 */

#ifndef CONSOLE_USB_H
#define CONSOLE_USB_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pro_pad.h"

enum { CONSOLE_USB_PADS = 4 };

// Called for every report the console sends to controller `pad`, before it's
// answered.
typedef void (*console_usb_listener_t)(uint8_t pad, const uint8_t *report, size_t length);

// Starts USB. `listener` may be NULL.
void console_usb_init(console_usb_listener_t listener);

// Services USB. Call as often as possible, and never less than every few ms.
void console_usb_task(void);

// What the player of `pad` (0 to 3) holds from now on.
void console_usb_set_state(uint8_t pad, const pro_pad_state_t *state);

// Whether the console has asked `pad` for its input.
bool console_usb_in_use(uint8_t pad);

#endif
