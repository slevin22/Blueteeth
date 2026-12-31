/*
 * BTstack's USB transport for this system (WinUSB; Linux: libusb), unmodified, with some calls wrapped. See
 * pc_transport.h.
 *
 * Derived from tools/adapter-test/transport.c (its fixes are the same); the original tries to open every USB device
 * on the PC, this one can only ever open the adapter named at start-up.
 */

// =============================================================================
// Includes
// =============================================================================

#ifdef _WIN32
#include <Windows.h>
#include <SetupAPI.h>
#include <Winusb.h>
#endif
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "bluetooth.h"
#include "bt_capture.h"
#include "btstack_run_loop.h"
#include "pc_adapter.h"
#include "pc_hearing.h"
#include "pc_os.h"
#include "pc_transport.h"
#include "radio_counts.h"

// =============================================================================
// Wrapped calls
// =============================================================================

// Counters and switches for the lost-event check (pc_transport.h).
static bool     pc_transport_usb_log;       // lines for commands, answers and joined reads (pc usblog on)
static uint32_t pc_transport_commands_sent;
static uint16_t pc_transport_event_packet_size; // the interrupt pipe's maximum packet size

// An HCI command on its way out: opcode (2), parameter length, parameters (never logged).
static void pc_transport_note_command(const uint8_t *command, uint32_t length)
{
    if (length < 3) {
        return;
    }
    pc_transport_commands_sent++;
    radio_counts_command(command, length);
    bt_capture_packet(HCI_COMMAND_DATA_PACKET, 0, command, length);
    if (pc_transport_usb_log) {
        char stamp[16];
        pc_os_time_of_day(stamp, sizeof stamp);
        printf("[usb %s] command 0x%04X, %lu bytes\n", stamp, (unsigned)(command[0] | (command[1] << 8)),
               (unsigned long)length);
    }
}

#ifdef _WIN32
static HANDLE pc_transport_open_allowed(const char *path, DWORD access, DWORD share, LPSECURITY_ATTRIBUTES security,
                                        DWORD creation, DWORD flags, HANDLE template_file)
{
    if (!pc_adapter_path_allowed(path)) {
        SetLastError(ERROR_NOT_SUPPORTED);
        return NULL;
    }
    HANDLE handle = CreateFileA(path, access, share, security, creation, flags, template_file);
    return handle == INVALID_HANDLE_VALUE ? NULL : handle;
}

// The original's search loop stops on a leftover "no more items" error.
static HDEVINFO pc_transport_list_usb_devices(const GUID *guid, PCSTR enumerator, HWND parent, DWORD flags)
{
    HDEVINFO list = SetupDiGetClassDevsA(guid, enumerator, parent, flags);
    if (list != INVALID_HANDLE_VALUE) {
        SetLastError(ERROR_SUCCESS);
    }
    return list;
}

// The original puts sizeof(int) in the setup packet in place of the command's length.
static BOOL pc_transport_control_transfer(WINUSB_INTERFACE_HANDLE handle, WINUSB_SETUP_PACKET setup, PUCHAR buffer,
                                          ULONG length, PULONG transferred, LPOVERLAPPED overlapped)
{
    setup.Length = (USHORT)length;
    if (buffer != NULL) {
        pc_transport_note_command(buffer, length);
    }
    return WinUsb_ControlTransfer(handle, setup, buffer, length, transferred, overlapped);
}

// Step A of the lost-event check: what the adapter says about its event pipe, and each command sent.

static BOOL pc_transport_query_pipe(WINUSB_INTERFACE_HANDLE handle, UCHAR alternate, UCHAR index, PWINUSB_PIPE_INFORMATION pipe)
{
    BOOL ok = WinUsb_QueryPipe(handle, alternate, index, pipe);
    if (ok && pipe->PipeType == UsbdPipeTypeInterrupt && pc_transport_event_packet_size == 0) {
        pc_transport_event_packet_size = pipe->MaximumPacketSize;
        printf("[usb] event pipe: maximum packet size %u\n", (unsigned)pipe->MaximumPacketSize);
    }
    return ok;
}

#undef CreateFile
#define CreateFile pc_transport_open_allowed
#undef SetupDiGetClassDevs
#define SetupDiGetClassDevs pc_transport_list_usb_devices
#define WinUsb_ControlTransfer pc_transport_control_transfer
#define WinUsb_QueryPipe       pc_transport_query_pipe

#pragma warning(push, 0)
#include "hci_transport_h2_winusb.c"
#pragma warning(pop)

static const hci_transport_t *pc_usb_original(void)
{
    return &hci_transport_usb;
}
#else
#include "linux/pc_transport_libusb.inc"
#endif

// =============================================================================
// Event log
// =============================================================================

enum {
    PC_TRANSPORT_EVENT_LOG_SIZE = 32,

    // HCI event codes and LE meta subevents (Core 5.3, Vol 4, Part E, 7.7).
    PC_EVENT_DISCONNECTION_COMPLETE = 0x05,
    PC_EVENT_COMMAND_COMPLETE       = 0x0E,
    PC_EVENT_COMMAND_STATUS         = 0x0F,
    PC_EVENT_COMPLETED_PACKETS      = 0x13, // too frequent to keep
    PC_EVENT_TRANSPORT_PACKET_SENT  = 0x6E, // made by BTstack itself after each command, not by the adapter
    PC_EVENT_LE_META                = 0x3E,
    PC_LE_CONNECTION_COMPLETE       = 0x01,
    PC_LE_ADVERTISING_REPORT        = 0x02,
    PC_LE_ENHANCED_CONNECTION       = 0x0A,
    PC_LE_EXTENDED_ADVERTISING      = 0x0D,
};

typedef struct {
    uint32_t when;
    uint8_t  code;
    uint8_t  sub;    // LE meta subevent, else 0
    uint8_t  status; // where the event has one
    bool     has_status;
    uint16_t opcode; // command status and complete
} pc_transport_event_t;

static pc_transport_event_t pc_transport_log[PC_TRANSPORT_EVENT_LOG_SIZE];
static uint32_t             pc_transport_log_total;
static void (*pc_transport_upper_handler)(uint8_t packet_type, uint8_t *packet, uint16_t size);

static void pc_transport_note(const uint8_t *packet, uint16_t size)
{
    uint8_t              code  = packet[0];
    pc_transport_event_t entry = {.when = pc_os_ticks_ms(), .code = code};
    bool                 keep  = code != PC_EVENT_COMPLETED_PACKETS;
    if (code == PC_EVENT_LE_META) {
        entry.sub = packet[2];
        if (entry.sub == PC_LE_ADVERTISING_REPORT || entry.sub == PC_LE_EXTENDED_ADVERTISING) {
            keep = false;
        }
        if ((entry.sub == PC_LE_CONNECTION_COMPLETE || entry.sub == PC_LE_ENHANCED_CONNECTION) && size >= 4) {
            entry.status     = packet[3];
            entry.has_status = true;
        }
    } else if (code == PC_EVENT_COMMAND_STATUS && size >= 6) {
        entry.status     = packet[2];
        entry.has_status = true;
        entry.opcode     = (uint16_t)(packet[4] | (packet[5] << 8));
    } else if (code == PC_EVENT_COMMAND_COMPLETE && size >= 6) {
        entry.opcode     = (uint16_t)(packet[3] | (packet[4] << 8));
        entry.status     = packet[5];
        entry.has_status = true;
    } else if (code == PC_EVENT_DISCONNECTION_COMPLETE) {
        entry.status     = packet[2];
        entry.has_status = true;
    }
    if (keep) {
        pc_transport_log[pc_transport_log_total++ % PC_TRANSPORT_EVENT_LOG_SIZE] = entry;
    }
}

// =============================================================================
// Lost-event check
// =============================================================================

static pc_transport_usb_stats_t pc_transport_stats;

// One event as text, without contents: its code, subevent, and for command answers the opcode, status and the
// number of commands the adapter will take.
static void pc_transport_describe(const uint8_t *piece, uint16_t length, char *text, size_t text_size)
{
    int used = snprintf(text, text_size, "0x%02X", piece[0]);
    if (piece[0] == PC_EVENT_LE_META && length >= 4 && used > 0 &&
        (piece[2] == PC_LE_CONNECTION_COMPLETE || piece[2] == PC_LE_ENHANCED_CONNECTION)) {
        used += snprintf(text + used, text_size - used, "/sub 0x%02X st 0x%02X", piece[2], piece[3]);
    } else if (piece[0] == PC_EVENT_LE_META && length >= 3 && used > 0) {
        used += snprintf(text + used, text_size - used, "/sub 0x%02X", piece[2]);
    } else if (piece[0] == PC_EVENT_COMMAND_COMPLETE && length >= 6 && used > 0) {
        used += snprintf(text + used, text_size - used, "/cmd 0x%04X st 0x%02X allow %u",
                         (unsigned)(piece[3] | (piece[4] << 8)), (unsigned)piece[5], (unsigned)piece[2]);
    } else if (piece[0] == PC_EVENT_COMMAND_STATUS && length >= 6 && used > 0) {
        used += snprintf(text + used, text_size - used, "/cmd 0x%04X st 0x%02X allow %u",
                         (unsigned)(piece[4] | (piece[5] << 8)), (unsigned)piece[2], (unsigned)piece[3]);
    } else if (piece[0] == PC_EVENT_DISCONNECTION_COMPLETE && length >= 6 && used > 0) {
        used += snprintf(text + used, text_size - used, "/st 0x%02X reason 0x%02X", piece[2], piece[5]);
    }
}

static bool pc_transport_is_answer(const uint8_t *piece, uint16_t length)
{
    if (piece[0] == PC_EVENT_COMMAND_COMPLETE && length >= 6) {
        return (piece[3] | (piece[4] << 8)) != 0; // opcode 0 answers nothing we sent
    }
    return piece[0] == PC_EVENT_COMMAND_STATUS && length >= 6 && (piece[4] | (piece[5] << 8)) != 0;
}

static void pc_transport_check_read(const uint8_t *packet, uint16_t size)
{
    pc_transport_stats.reads++;
    char     text[256] = ""; // filled only while the log is on: this runs for every event
    uint16_t at        = 0;
    uint32_t pieces    = 0;
    bool     cut       = false;
    while (size - at >= 2) {
        uint16_t length = (uint16_t)(2 + packet[at + 1]);
        if (at + length > size) {
            cut = true;
            break;
        }
        const uint8_t *piece = packet + at;
        bool           answer = pc_transport_is_answer(piece, length);
        if (answer) {
            pc_transport_stats.answers_seen++;
        }
        if (pieces > 0) {
            pc_transport_stats.later_events++;
            if (answer) {
                pc_transport_stats.later_answers++;
            }
        }
        pc_hearing_event(piece, length, pieces > 0, pc_os_ticks_ms());
        bt_capture_packet(HCI_EVENT_PACKET, 1, piece, length);
        radio_counts_event(piece, length, pieces > 0, btstack_run_loop_get_time_ms());
        // BTstack passes some of these on to nobody.
        if (length >= 13 && piece[0] == HCI_EVENT_CONNECTION_COMPLETE && piece[2] != ERROR_CODE_SUCCESS) {
            printf("[usb] a Classic connection failed (status 0x%02x)\n", piece[2]);
        } else if (length >= 6 && piece[0] == HCI_EVENT_COMMAND_STATUS && piece[2] != ERROR_CODE_SUCCESS &&
                   little_endian_read_16(piece, 4) == HCI_OPCODE_HCI_ACCEPT_CONNECTION_REQUEST) {
            printf("[usb] the adapter wouldn't accept a Classic connection (status 0x%02x)\n", piece[2]);
        }
        size_t used = strlen(text);
        if (pc_transport_usb_log && used + 40 < sizeof text) {
            snprintf(text + used, sizeof text - used, "%s", pieces > 0 ? " + " : "");
            pc_transport_describe(piece, length, text + strlen(text), sizeof text - strlen(text));
        }
        pieces++;
        at = (uint16_t)(at + length);
    }
    bool joined = pieces > 1 || (pieces == 1 && at < size);
    if (pieces > 1) {
        pc_transport_stats.joined++;
    }
    if (cut) {
        pc_transport_stats.odd++;
    }
    if (pc_transport_usb_log) {
        // Every event but adverts and completed-packet counts (too many), with the time of day.
        bool noisy = packet[0] == PC_EVENT_COMPLETED_PACKETS || packet[0] == PC_EVENT_TRANSPORT_PACKET_SENT ||
                     (packet[0] == PC_EVENT_LE_META && size >= 3 &&
                      (packet[2] == PC_LE_ADVERTISING_REPORT || packet[2] == PC_LE_EXTENDED_ADVERTISING));
        if (joined || cut || !noisy) {
            char stamp[16];
            pc_os_time_of_day(stamp, sizeof stamp);
            printf("[usb %s] %s%s\n", stamp, joined || cut ? (cut ? "CUT read: " : "JOINED read: ") : "event ", text);
        }
    }
}

void pc_transport_usb_stats(pc_transport_usb_stats_t *stats)
{
    *stats               = pc_transport_stats;
    stats->commands_sent = pc_transport_commands_sent;
    stats->packet_size   = pc_transport_event_packet_size;
}

void pc_transport_usb_stats_reset(void)
{
    memset(&pc_transport_stats, 0, sizeof pc_transport_stats);
    pc_transport_commands_sent = 0;
}

void pc_transport_usb_log_set(bool on)
{
    pc_transport_usb_log = on;
}

static void pc_transport_logging_handler(uint8_t packet_type, uint8_t *packet, uint16_t size)
{
    if (packet_type == HCI_EVENT_PACKET && size >= 2) {
        pc_transport_check_read(packet, size);
    }
    if (packet_type == HCI_EVENT_PACKET && size >= 3) {
        pc_transport_note(packet, size);
    }
    if (packet_type == HCI_ACL_DATA_PACKET) {
        radio_counts_acl(false, packet, size);
        bt_capture_packet(HCI_ACL_DATA_PACKET, 1, packet, size);
    }
    if (!pc_transport_upper_handler) {
        return;
    }
    // A read can hold more than one event (pc_transport_check_read); BTstack takes only the first, so it gets them
    // one by one, from a copy: handling one can close the transport, which on Linux frees the original.
    if (packet_type == HCI_EVENT_PACKET && size >= 2 && 2 + packet[1] < size) {
        static uint8_t copy[HCI_ACL_BUFFER_SIZE];
        uint16_t       length = size < sizeof copy ? size : (uint16_t)sizeof copy;
        memcpy(copy, packet, length);
        for (uint16_t at = 0; length - at >= 2 && at + 2 + copy[at + 1] <= length && usb_transport_open;) {
            uint16_t event = (uint16_t)(2 + copy[at + 1]);
            pc_transport_upper_handler(packet_type, &copy[at], event);
            at = (uint16_t)(at + event);
        }
        return;
    }
    pc_transport_upper_handler(packet_type, packet, size);
}

static void pc_transport_register_handler(void (*handler)(uint8_t packet_type, uint8_t *packet, uint16_t size))
{
    pc_transport_upper_handler = handler;
    usb_register_packet_handler(&pc_transport_logging_handler);
}

// =============================================================================
// Public API
// =============================================================================

static hci_transport_t pc_transport_logged;
static int (*pc_transport_lower_send)(uint8_t packet_type, uint8_t *packet, int size);

static int pc_transport_send(uint8_t packet_type, uint8_t *packet, int size)
{
    // Before it goes: BTstack may have the buffer back afterwards.
    if (packet_type == HCI_ACL_DATA_PACKET && size > 0) {
        radio_counts_acl(true, packet, (uint32_t)size);
        bt_capture_packet(HCI_ACL_DATA_PACKET, 0, packet, (uint32_t)size);
    }
    return pc_transport_lower_send(packet_type, packet, size);
}

const hci_transport_t *pc_transport_instance(void)
{
    pc_transport_logged                         = *pc_usb_original();
    pc_transport_logged.register_packet_handler = &pc_transport_register_handler;
    pc_transport_lower_send                     = pc_transport_logged.send_packet;
    pc_transport_logged.send_packet             = &pc_transport_send;
    return &pc_transport_logged;
}

uint32_t pc_transport_event_count(void)
{
    return pc_transport_log_total < PC_TRANSPORT_EVENT_LOG_SIZE ? pc_transport_log_total : PC_TRANSPORT_EVENT_LOG_SIZE;
}

bool pc_transport_event_text(uint32_t n, uint32_t base, char *text, size_t text_size)
{
    uint32_t count = pc_transport_event_count();
    if (n >= count) {
        return false;
    }
    const pc_transport_event_t *e =
        &pc_transport_log[(pc_transport_log_total - count + n) % PC_TRANSPORT_EVENT_LOG_SIZE];
    int length = snprintf(text, text_size, "%+6ld ms  event 0x%02X", (long)(int32_t)(e->when - base), e->code);
    if (e->sub && length > 0 && (size_t)length < text_size) {
        length += snprintf(text + length, text_size - length, "  sub 0x%02X", e->sub);
    }
    if (e->opcode && length > 0 && (size_t)length < text_size) {
        length += snprintf(text + length, text_size - length, "  command 0x%04X", e->opcode);
    }
    if (e->has_status && length > 0 && (size_t)length < text_size) {
        snprintf(text + length, text_size - length, "  status 0x%02X", e->status);
    }
    return true;
}

void pc_transport_event_clear(void)
{
    pc_transport_log_total = 0;
}
