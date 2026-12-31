/*
 * USB descriptors of the controllers a console's node shows, but for the Pro
 * Controller's (console_usb.c). What each kind is: console_kinds.h.
 *
 * The Xbox 360 controller has our own IDs, not Microsoft's: with those
 * Windows takes the whole port for one controller. A Microsoft OS 2.0
 * descriptor marks each interface as one instead, and Linux' xpad knows our
 * vendor ID and goes by the interface.
 */

#ifndef CONSOLE_DESC_H
#define CONSOLE_DESC_H

#include <stddef.h>
#include <stdint.h>

#include "console_kinds.h"

// Builds them. Call before USB starts, with any kind but the Pro Controller.
void console_desc_init(const console_kinds_t *kinds);

const uint8_t *console_desc_device(void);
const uint8_t *console_desc_configuration(void);

// The text of string `index` (1 on), or NULL if it has none.
const char *console_desc_string(uint8_t index);

// The HID report descriptor of USB interface `index`; NULL for one that isn't
// HID. After the Xbox 360 controllers comes a mouse, for touchpads.
const uint8_t *console_desc_reports(uint8_t index, size_t *length);

// The BOS descriptor and the Microsoft OS 2.0 set it names; NULL for a kind
// without. `CONSOLE_DESC_MS_REQUEST` and index 7 ask for the set.
enum { CONSOLE_DESC_MS_REQUEST = 1 };
const uint8_t *console_desc_bos(void);
const uint8_t *console_desc_ms_os_20(size_t *length);

#endif
