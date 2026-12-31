/*
 * TinyUSB class driver for a console's controllers. See pad_usb.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pad_usb.h"

#include <string.h>

#include "device/usbd_pvt.h"

// =============================================================================
// State
// =============================================================================

typedef struct {
    bool     open;
    uint8_t  in;
    uint8_t  out; // 0: none
    uint16_t out_packet;
} pad_usb_port_t;

static const pad_usb_events_t *pad_usb_events;
static pad_usb_port_t          pad_usb_ports[PAD_USB_PADS]; // by interface number

CFG_TUD_MEM_SECTION CFG_TUSB_MEM_ALIGN static uint8_t pad_usb_in[PAD_USB_PADS][PAD_USB_PACKET];
CFG_TUD_MEM_SECTION CFG_TUSB_MEM_ALIGN static uint8_t pad_usb_out[PAD_USB_PADS][PAD_USB_PACKET];
CFG_TUD_MEM_SECTION CFG_TUSB_MEM_ALIGN static uint8_t pad_usb_control[PAD_USB_PACKET];

// =============================================================================
// Helpers
// =============================================================================

// One packet at a time: that's a whole report.
static void pad_usb_listen(uint8_t rhport, uint8_t pad)
{
    const pad_usb_port_t *port = &pad_usb_ports[pad];
    if (port->out != 0 && !usbd_edpt_busy(rhport, port->out)) {
        usbd_edpt_xfer(rhport, port->out, pad_usb_out[pad], port->out_packet);
    }
}

// =============================================================================
// The driver (TinyUSB calls these from tud_task())
// =============================================================================

static void pad_usb_reset(uint8_t rhport)
{
    (void)rhport;
    memset(pad_usb_ports, 0, sizeof pad_usb_ports);
}

static void pad_usb_start(void)
{
    pad_usb_reset(0);
}

static uint16_t pad_usb_open(uint8_t rhport, const tusb_desc_interface_t *interface, uint16_t most)
{
    uint8_t pad = interface->bInterfaceNumber;
    if (pad >= PAD_USB_PADS) {
        return 0;
    }
    pad_usb_port_t *port   = &pad_usb_ports[pad];
    const uint8_t  *at     = tu_desc_next(interface);
    uint16_t        length = tu_desc_len(interface);
    while (length < most && tu_desc_type(at) != TUSB_DESC_INTERFACE) {
        if (tu_desc_type(at) == TUSB_DESC_ENDPOINT) {
            const tusb_desc_endpoint_t *endpoint = (const tusb_desc_endpoint_t *)at;
            if (!usbd_edpt_open(rhport, endpoint)) {
                return 0;
            }
            if (tu_edpt_dir(endpoint->bEndpointAddress) == TUSB_DIR_IN) {
                port->in = endpoint->bEndpointAddress;
            } else {
                port->out        = endpoint->bEndpointAddress;
                port->out_packet = tu_edpt_packet_size(endpoint);
            }
        }
        length = (uint16_t)(length + tu_desc_len(at));
        at     = tu_desc_next(at);
    }
    port->open = true;
    pad_usb_listen(rhport, pad);
    return length;
}

static bool pad_usb_on_control(uint8_t rhport, uint8_t stage, const tusb_control_request_t *request)
{
    uint8_t pad = tu_u16_low(request->wIndex);
    if (request->bmRequestType_bit.recipient != TUSB_REQ_RCPT_INTERFACE || pad >= PAD_USB_PADS) {
        return false;
    }
    const bool    class = request->bmRequestType_bit.type == TUSB_REQ_TYPE_CLASS;
    const uint8_t type = tu_u16_high(request->wValue), id = tu_u16_low(request->wValue);
    if (!class) {
        size_t         length  = 0;
        const uint8_t *reports = pad_usb_events->reports(pad, &length);
        if (reports == NULL || request->bRequest != TUSB_REQ_GET_DESCRIPTOR ||
            type != HID_DESC_TYPE_REPORT) {
            return false;
        }
        return stage != CONTROL_STAGE_SETUP ||
               tud_control_xfer(rhport, request, (void *)(uintptr_t)reports, (uint16_t)length);
    }
    switch (request->bRequest) {
    case HID_REQ_CONTROL_GET_REPORT:
        if (stage == CONTROL_STAGE_SETUP) {
            size_t length = pad_usb_events->on_asked(pad, type, id, pad_usb_control);
            return length != 0 &&
                   tud_control_xfer(rhport, request, pad_usb_control, (uint16_t)length);
        }
        return true;
    case HID_REQ_CONTROL_SET_REPORT:
        if (stage == CONTROL_STAGE_SETUP) {
            return request->wLength <= sizeof pad_usb_control &&
                   tud_control_xfer(rhport, request, pad_usb_control, request->wLength);
        }
        if (stage == CONTROL_STAGE_ACK) {
            pad_usb_events->on_output(pad, true, type, id, pad_usb_control, request->wLength);
        }
        return true;
    case HID_REQ_CONTROL_SET_IDLE:
    case HID_REQ_CONTROL_SET_PROTOCOL:
        return stage != CONTROL_STAGE_SETUP || tud_control_status(rhport, request);
    default:
        return false;
    }
}

static bool pad_usb_on_transfer(uint8_t rhport, uint8_t endpoint, xfer_result_t result,
                                uint32_t length)
{
    for (uint8_t pad = 0; pad < PAD_USB_PADS; pad++) {
        const pad_usb_port_t *port = &pad_usb_ports[pad];
        if (!port->open) {
            continue;
        }
        if (endpoint == port->in) {
            if (result == XFER_RESULT_SUCCESS) {
                pad_usb_events->on_sent(pad);
            }
            return true;
        }
        if (port->out != 0 && endpoint == port->out) {
            if (result == XFER_RESULT_SUCCESS) {
                pad_usb_events->on_output(pad, false, 0, 0, pad_usb_out[pad], length);
            }
            pad_usb_listen(rhport, pad);
            return true;
        }
    }
    return true;
}

static const usbd_class_driver_t PAD_USB_DRIVER = {
    .name            = "PADS",
    .init            = &pad_usb_start,
    .reset           = &pad_usb_reset,
    .open            = &pad_usb_open,
    .control_xfer_cb = &pad_usb_on_control,
    .xfer_cb         = &pad_usb_on_transfer,
};

// The SDK's own, which has its reset driver; the console test's image has none.
const usbd_class_driver_t *__real_usbd_app_driver_get_cb(uint8_t *count) TU_ATTR_WEAK;
const usbd_class_driver_t *__wrap_usbd_app_driver_get_cb(uint8_t *count);

const usbd_class_driver_t *__wrap_usbd_app_driver_get_cb(uint8_t *count)
{
    if (pad_usb_events != NULL) {
        *count = 1;
        return &PAD_USB_DRIVER;
    }
    *count = 0;
    return __real_usbd_app_driver_get_cb != NULL ? __real_usbd_app_driver_get_cb(count) : NULL;
}

// =============================================================================
// Public API
// =============================================================================

void pad_usb_init(const pad_usb_events_t *events)
{
    pad_usb_events = events;
}

bool pad_usb_ready(uint8_t pad)
{
    const pad_usb_port_t *port = &pad_usb_ports[pad];
    return tud_ready() && port->open && !usbd_edpt_busy(TUD_OPT_RHPORT, port->in);
}

void pad_usb_send(uint8_t pad, const uint8_t *report, size_t length)
{
    memcpy(pad_usb_in[pad], report, length);
    usbd_edpt_xfer(TUD_OPT_RHPORT, pad_usb_ports[pad].in, pad_usb_in[pad], (uint16_t)length);
}
