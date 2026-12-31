/*
 * TinyUSB class driver for the controllers a console's node shows, but for
 * the Pro Controller, which TinyUSB's own HID class carries (console_usb.c).
 *
 * That one can't: the Xbox controllers aren't HID, a DualShock 3's answers
 * don't start with their report ID, and the GameCube adapter's packets are
 * shorter than the buffer it waits to fill. This one moves packets as they
 * are and hands control requests on.
 *
 * It takes the place of the SDK's reset driver, which a console's node has no
 * interface for (the link wraps usbd_app_driver_get_cb; CMakeLists.txt).
 */

#ifndef PAD_USB_H
#define PAD_USB_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "tusb.h"

enum { PAD_USB_PADS = 5, PAD_USB_PACKET = 64 }; // four controllers, a mouse

typedef struct {
    // The host has taken a report of interface `pad`.
    void (*on_sent)(uint8_t pad);
    // A report from the host; `control`: by a control request, of report ID
    // `id` and HID type `type`. From the endpoint both are 0.
    void (*on_output)(uint8_t pad, bool control, uint8_t type, uint8_t id, const uint8_t *report,
                      size_t length);
    // The answer to a control request for a report, at most PAD_USB_PACKET
    // bytes. Returns its length, 0 to refuse.
    size_t (*on_asked)(uint8_t pad, uint8_t type, uint8_t id, uint8_t *answer);
    // The HID report descriptor of interface `pad`, NULL if there's none.
    const uint8_t *(*reports)(uint8_t pad, size_t *length);
} pad_usb_events_t;

// Takes over the interfaces. Call before USB starts; `events` must stay.
void pad_usb_init(const pad_usb_events_t *events);

// Whether interface `pad` can take a report.
bool pad_usb_ready(uint8_t pad);
void pad_usb_send(uint8_t pad, const uint8_t *report, size_t length);

#endif
