/*
 * HID start trace. See hid_trace.h.
 */

#include "hid_trace.h"

#if BLUETEETH_TRACE_HID_START

#include <inttypes.h>
#include <stdio.h>

#include "hci_dump.h"

enum {
    HID_TRACE_ACL_HEADER = 4,
    HID_TRACE_ATT_OPCODE = 8, // after the ACL and L2CAP headers
    HID_TRACE_CID_ATT    = 4,
    HID_TRACE_CID_SIGNAL = 5,
    // Most request bytes shown after the opcode: two handles and a 16-bit
    // UUID, or a handle and an offset. Writes show the handle only.
    HID_TRACE_REQUEST_BYTES = 6,
};

static hci_con_handle_t hid_trace_handle = HCI_CON_HANDLE_INVALID;
static uint32_t         hid_trace_since_ms;

static void hid_trace_prefix(void)
{
    printf("[hid] +%" PRIu32 " ms ", btstack_run_loop_get_time_ms() - hid_trace_since_ms);
}

static const char *hid_trace_att_name(uint8_t opcode)
{
    switch (opcode) {
    case 0x01: return "error";
    case 0x02: return "MTU request";
    case 0x03: return "MTU answer";
    case 0x04: return "find info";
    case 0x05: return "find info answer";
    case 0x06: return "find by type value";
    case 0x07: return "find by type value answer";
    case 0x08: return "read by type";
    case 0x09: return "read by type answer";
    case 0x0A: return "read";
    case 0x0B: return "read answer";
    case 0x0C: return "read blob";
    case 0x0D: return "read blob answer";
    case 0x10: return "read by group";
    case 0x11: return "read by group answer";
    case 0x12: return "write";
    case 0x13: return "write answer";
    case 0x1B: return "notification";
    case 0x1D: return "indication";
    case 0x1E: return "indication answer";
    case 0x52: return "write without answer";
    default: return "other";
    }
}

// How many bytes after the opcode may be shown: handles, types, offsets and
// error codes, never an attribute's value.
static uint16_t hid_trace_shown(uint8_t opcode)
{
    switch (opcode) {
    case 0x01: return 4; // the request, its handle, the error
    case 0x02:
    case 0x03:
    case 0x0A:
    case 0x12:
    case 0x52: return 2;
    case 0x0C: return 4;
    case 0x04:
    case 0x06:
    case 0x08:
    case 0x10: return HID_TRACE_REQUEST_BYTES;
    default: return 0;
    }
}

static void hid_trace_acl(bool in, const uint8_t *packet, uint16_t length)
{
    uint16_t header = little_endian_read_16(packet, 0);
    if ((header & 0x0FFF) != hid_trace_handle) {
        return;
    }
    const char *way = in ? "<=" : "=>";
    if (((header >> 12) & 3) == 1) {
        hid_trace_prefix();
        printf("%s (continued, %u bytes)\n", way, (unsigned)(length - HID_TRACE_ACL_HEADER));
        return;
    }
    if (length <= HID_TRACE_ATT_OPCODE) {
        return;
    }
    uint16_t channel = little_endian_read_16(packet, 6);
    uint8_t  opcode  = packet[HID_TRACE_ATT_OPCODE];
    uint16_t size    = little_endian_read_16(packet, 4);
    if (channel == HID_TRACE_CID_SIGNAL) {
        hid_trace_prefix();
        printf("%s signalling 0x%02x, %u bytes\n", way, opcode, (unsigned)size);
    } else if (channel == HID_TRACE_CID_ATT) {
        hid_trace_prefix();
        printf("%s %s (0x%02x), %u bytes", way, hid_trace_att_name(opcode), opcode, (unsigned)size);
        uint16_t shown = hid_trace_shown(opcode);
        for (uint16_t i = 0; i < shown && HID_TRACE_ATT_OPCODE + 1 + i < length; i++) {
            printf("%s%02x", i == 0 ? ": " : " ", packet[HID_TRACE_ATT_OPCODE + 1 + i]);
        }
        printf("\n");
    }
}

static void hid_trace_event(const uint8_t *packet, uint16_t length)
{
    if (packet[0] == HCI_EVENT_NUMBER_OF_COMPLETED_PACKETS && length >= 7) {
        if ((little_endian_read_16(packet, 3) & 0x0FFF) == hid_trace_handle) {
            hid_trace_prefix();
            printf("   sent and acknowledged: %u\n", (unsigned)little_endian_read_16(packet, 5));
        }
    } else if (packet[0] == HCI_EVENT_LE_META && length >= 3 &&
               packet[2] != HCI_SUBEVENT_LE_ADVERTISING_REPORT &&
               packet[2] != HCI_SUBEVENT_LE_EXTENDED_ADVERTISING_REPORT) {
        hid_trace_prefix();
        printf("   link event 0x%02x\n", packet[2]);
    }
}

static void hid_trace_packet(uint8_t type, uint8_t in, uint8_t *packet, uint16_t length)
{
    if (hid_trace_handle == HCI_CON_HANDLE_INVALID || length < HID_TRACE_ACL_HEADER) {
        return;
    }
    if (type == HCI_ACL_DATA_PACKET) {
        hid_trace_acl(in != 0, packet, length);
    } else if (type == HCI_EVENT_PACKET) {
        hid_trace_event(packet, length);
    }
}

static void hid_trace_message(int level, const char *format, va_list args)
{
    (void)level; // only errors are compiled in (btstack_config.h)
    printf("[btstack] ");
    vprintf(format, args);
    printf("\n");
}

void hid_trace_init(void)
{
    static const hci_dump_t trace = {
        .log_packet  = &hid_trace_packet,
        .log_message = &hid_trace_message,
    };
    hci_dump_init(&trace);
    printf("[hid] TRACE BUILD: prints how BLE devices' HID services are read\n");
}

void hid_trace_link(hci_con_handle_t handle)
{
    if (handle != HCI_CON_HANDLE_INVALID) {
        hid_trace_since_ms = btstack_run_loop_get_time_ms();
    } else if (hid_trace_handle != HCI_CON_HANDLE_INVALID) {
        hid_trace_prefix();
        printf("start over\n");
    }
    hid_trace_handle = handle;
}

#endif
