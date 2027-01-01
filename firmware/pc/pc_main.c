/*
 * Blueteeth PC node: the node firmware's shared Bluetooth code (firmware/src) running on Windows or Linux on one
 * named Realtek USB adapter (docs/pc-adapter-plan.md §5). Stage 1 is the M1 set with a console; the tunnel variant
 * (BLUETEETH_PC_TUNNEL, started with --tunnel) adds the tunnel to the service on standard input and output.
 *
 * The program opens only the adapter it is told to, keeps its pairing in its own data folder, and refuses to start
 * when another copy already uses that adapter or that folder. Nothing is shared between copies.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ble/le_device_db_tlv.h"
#include "btstack.h"
#include "btstack_chipset_realtek.h"
#include "btstack_memory.h"
#include "classic/btstack_link_key_db_tlv.h"
#include "console.h"
#include "discovery.h"
#include "hardware/watchdog.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "switch2_wake.h"
#include "tv_node.h"
#include "identity.h"
#include "pc_adapter.h"
#include "pc_address.h"
#include "pc_connect.h"
#include "pc_hearing.h"
#include "pc_os.h"
#include "pc_storage.h"
#include "pc_stdin.h"
#include "pc_trace.h"
#include "pc_transport.h"
#include "pico/cyw43_arch.h"
#include "pico/unique_id.h"
#include "radio.h"
#include "report_log.h"
#include "storage.h"
#if BLUETEETH_USB_LINK
#include "pc_link.h"
#include "tunnel_node.h"
#endif
#ifndef _WIN32
#include "linux/pc_usb_libusb.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_EXIT_OK        = 0,
    PC_EXIT_FAILED    = 1, // started, then something went wrong
    PC_EXIT_USAGE     = 2, // nothing was started: missing or unknown arguments
    PC_EXIT_ADAPTER   = 3, // the named adapter cannot be used
    PC_EXIT_SECOND    = 4, // another copy already uses that adapter or folder
    PC_EXIT_FILES     = 5, // data or firmware folder not usable
    PC_EXIT_GONE      = 6, // the adapter was unplugged (the service starts the program again when it is back)
    PC_EXIT_SERVICE   = 7, // the service closed the pipe
    PC_EXIT_RESTART   = 8, // the service asked for a restart (NODE_SETTINGS action 0x81): it starts the program again
    PC_EXIT_CHIP      = 9, // the adapter has another chip than its USB ID stands for

    PC_PRESENT_EVERY_MS = 2000, // how often the adapter is checked to still be there
    PC_LINK_WAIT_MS     = 5000, // the service link starts when the radio is up, or after this long without it

    PC_POLL_MS        = 200,   // how often a stop request from Ctrl-C is looked for
    PC_START_LIMIT_MS = 30000, // the radio must be working by then (the firmware load takes about a second)
    PC_STOP_LIMIT_MS  = 8000,  // and off by then after a stop

    // The Realtek RTL8761BU's row in BTstack's chipset table, and the files it loads.
    PC_REALTEK_PRODUCT_ID = 0x8771,

    // What this chip family reports while it runs from its ROM. The RTL8761B's HCI revision is 0x000B (Linux's
    // btrtl.c); these two have the same LMP subversion and need other firmware. Newer versions of an adapter can
    // have another chip under the same USB ID.
    PC_REALTEK_ROM_SUBVERSION = 0x8761,
    PC_REALTEK_8761A_REVISION = 0x000A,
    PC_REALTEK_8761C_REVISION = 0x000E,

    // 2 s link supervision timeout (plan §4): BTstack's defaults for the rest. Units: scan 0.625 ms, interval
    // 1.25 ms, timeout 10 ms (Core 5.3, Vol 4, Part E, 7.8.12).
    PC_SCAN_INTERVAL        = 0x0060,
    PC_SCAN_WINDOW          = 0x0030, // half the interval: the radio listens half the time while connecting
    PC_SCAN_WINDOW_FULL     = 0x0060, // --connect-window full: listens all the time
    PC_SCAN_LOOP_STEP_MS    = 300,    // pc scanloop: between each stop and start

    // HCI Read Local Version Information (Core 5.3, Vol 4, Part E, 7.4.1) and its command complete event: event
    // code, length, commands allowed, opcode (2), then status, HCI version, HCI revision (2), LMP version,
    // manufacturer (2), LMP subversion (2).
    PC_OPCODE_READ_VERSION         = 0x1001,
    PC_READ_VERSION_REVISION_AT    = 7,
    PC_READ_VERSION_SUBVERSION_AT  = 12,
    PC_READ_VERSION_SIZE           = 14,
    PC_FIRMWARE_VERSION_AT         = 8, // in the Realtek firmware file: the version, low byte first
    PC_FIRMWARE_HEADER_SIZE        = 12,
    PC_CONNECTION_MIN       = 0x0008,
    PC_CONNECTION_MAX       = 0x0018,
    PC_CONNECTION_LATENCY   = 4,
    PC_SUPERVISION_TIMEOUT  = 200,
};

// identity.c's tag for the shared address ("BRAD"), for the test command that stands in for the service.
#define PC_SHARED_ADDRESS_TAG ((uint32_t)('B' << 24 | 'R' << 16 | 'A' << 8 | 'D'))

// The first two bytes of the serial ("PC" in ASCII, so the text starts 5043).
#define PC_SERIAL_PREFIX_0 0x50
#define PC_SERIAL_PREFIX_1 0x43

// Realtek's two files, under the names BTstack's own table gives them (linux-firmware's, without ".bin"): BTstack
// opens exactly these (pc_stack_init), so the release ships them so named (packaging/build-release.ps1).
#define PC_FIRMWARE_FILE "rtl8761bu_fw"
#define PC_CONFIG_FILE   "rtl8761bu_config"
#define PC_TLV_FILE          "blueteeth.tlv"

// =============================================================================
// State
// =============================================================================

static btstack_packet_callback_registration_t pc_hci_registration;
static btstack_timer_source_t                 pc_watch_timer; // the start or stop is overdue, or --run-seconds is up
static bool                                   pc_stopping;
static uint16_t                               pc_connect_window = PC_SCAN_WINDOW; // while a connection is being made
static btstack_timer_source_t                 pc_poll_timer; // looks for a request to stop
static uint32_t                               pc_poll_count;
static const char                            *pc_adapter_path;
static bool                                   pc_tunnel;       // the tunnel to the service runs on standard input and output
static bool                                   pc_logging;      // the text goes to the --log file
#if BLUETEETH_USB_LINK
static bool                                   pc_link_started;
#endif
static int                                  pc_exit_code = PC_EXIT_OK;

// =============================================================================
// Platform functions the shared sources expect (the Pico SDK's, for this PC)
// =============================================================================

// identity.c adds 1 to the last byte of what it gets, as for the Pico's Wi-Fi address; the PC's factory
// address is the adapter's own.
void cyw43_hal_get_mac(int interface_index, uint8_t mac[6])
{
    (void)interface_index;
    if (!pc_address_own(mac)) {
        memset(mac, 0, BD_ADDR_LEN);
    }
    mac[BD_ADDR_LEN - 1]--;
}

static void pc_stop(int exit_code);

void watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t delay_ms)
{
    (void)pc;
    (void)sp;
    (void)delay_ms;
    // A PC node's restart is the program ending and the service starting it again (plan §3). Its own exit code
    // tells the service this stop was asked for, and by it.
    printf("[pc] restart asked for: stopping, to be started again\n");
    pc_stop(PC_EXIT_RESTART);
}

void watchdog_update(void)
{
}

// Report bytes are for a person at this program's console: with --tunnel the text goes to the service, and with --log
// to a file.
void report_log_to_screen(const char *line)
{
    if (!pc_tunnel && !pc_logging) {
        printf("%s\n", line);
    }
}

// tunnel_node.c's storage report counts flash-bank errors; a file has none.
void flash_bank_report(int *failures, int *last_error);
void flash_bank_report(int *failures, int *last_error)
{
    *failures   = 0;
    *last_error = 0;
}

// The node serial: "5043" then the adapter's own address as it was the first time this data folder saw it
// (pc_address.c keeps it), so it stays the same once the shared address is applied.
void pico_get_unique_board_id(pico_unique_board_id_t *id)
{
    memset(id, 0, sizeof *id);
    id->id[0] = PC_SERIAL_PREFIX_0;
    id->id[1] = PC_SERIAL_PREFIX_1;
    pc_address_own(&id->id[2]);
}

void pico_get_unique_board_id_string(char *out, unsigned length)
{
    pico_unique_board_id_t id;
    pico_get_unique_board_id(&id);
    static const char hex[] = "0123456789ABCDEF";
    unsigned          at    = 0;
    for (int i = 0; i < PICO_UNIQUE_BOARD_ID_SIZE_BYTES && at + 2 < length; i++) {
        out[at++] = hex[id.id[i] >> 4];
        out[at++] = hex[id.id[i] & 0x0F];
    }
    if (length > 0) {
        out[at < length ? at : length - 1] = '\0';
    }
}

// =============================================================================
// Helpers
// =============================================================================

// The full path of `name` in `folder`; false when it doesn't fit.
static bool pc_path_in(const char *folder, const char *name, char *path, size_t path_size)
{
    int length = snprintf(path, path_size, "%s" PC_OS_SEPARATOR "%s", folder, name);
    return length > 0 && (size_t)length < path_size;
}

// Finds Realtek's two files in the folder and keeps their full paths.
static char pc_firmware_path[PC_STORAGE_PATH_MAX];
static char pc_config_path[PC_STORAGE_PATH_MAX];

static bool pc_pick_files(const char *folder)
{
    return pc_path_in(folder, PC_FIRMWARE_FILE, pc_firmware_path, sizeof pc_firmware_path) &&
           pc_path_in(folder, PC_CONFIG_FILE, pc_config_path, sizeof pc_config_path) &&
           pc_os_file_exists(pc_firmware_path) && pc_os_file_exists(pc_config_path);
}

static void pc_arm_watch(uint32_t ms, void (*handler)(btstack_timer_source_t *))
{
    btstack_run_loop_remove_timer(&pc_watch_timer);
    btstack_run_loop_set_timer_handler(&pc_watch_timer, handler);
    btstack_run_loop_set_timer(&pc_watch_timer, ms);
    btstack_run_loop_add_timer(&pc_watch_timer);
}

static void pc_leave_run_loop(void)
{
    btstack_run_loop_trigger_exit();
    // The run loop looks at its exit flag only at the top of its loop; with no other timer it would wait
    // forever. Wake it (also safe from another thread).
    btstack_run_loop_poll_data_sources_from_irq();
}

static void pc_on_start_overdue(btstack_timer_source_t *timer)
{
    (void)timer;
    printf("[pc] FAILED: the adapter did not finish starting\n");
    pc_exit_code = PC_EXIT_FAILED;
    pc_leave_run_loop();
}

static void pc_on_stop_overdue(btstack_timer_source_t *timer)
{
    (void)timer;
    printf("[pc] FAILED: the adapter did not switch off cleanly\n");
    pc_exit_code = PC_EXIT_FAILED;
    pc_leave_run_loop();
}

static void pc_on_run_time_up(btstack_timer_source_t *timer)
{
    (void)timer;
    printf("[pc] the time given with --run-seconds is up\n");
    pc_stop(PC_EXIT_OK);
}

// Switches the radio off, then leaves the run loop. Runs on the run loop.
static void pc_stop(int exit_code)
{
    if (pc_stopping) {
        return;
    }
    pc_stopping = true;
    if (pc_exit_code == PC_EXIT_OK) {
        pc_exit_code = exit_code;
    }
    if (hci_get_state() == HCI_STATE_OFF) {
        pc_leave_run_loop();
        return;
    }
    printf("[pc] stopping: closing links and switching the radio off\n");
    pc_arm_watch(PC_STOP_LIMIT_MS, &pc_on_stop_overdue);
    hci_power_control(HCI_POWER_OFF);
}

#if BLUETEETH_USB_LINK
static void pc_start_link(void)
{
    if (!pc_tunnel || pc_link_started) {
        return;
    }
    pc_link_started = true;
    pc_link_start();
}

static void pc_on_link_closed(void)
{
    printf("[pc] the service closed the pipe; stopping\n");
    pc_stop(PC_EXIT_SERVICE);
}
#endif

// What the adapter hears, for the log (docs/pc-adapter-plan.md §15).
static void pc_report_hearing(void)
{
    if (!radio_enabled() || hci_get_state() != HCI_STATE_WORKING) {
        pc_hearing_restart();
        return;
    }
    char text[200];
    int  connected = hid_classic_connected_count() + hid_le_connected_count();
    if (!pc_hearing_tick(connected, pc_os_ticks_ms(), text, sizeof text)) {
        return;
    }
#if BLUETEETH_USB_LINK
    if (pc_tunnel) {
        tunnel_node_log_info(text);
    }
#endif
    printf("[pc] %s\n", text);
}

static void pc_on_poll(btstack_timer_source_t *timer)
{
    if (pc_os_stop_asked()) {
        pc_stop(PC_EXIT_OK);
        return;
    }
    pc_poll_count++;
    if (pc_poll_count * PC_POLL_MS % PC_PRESENT_EVERY_MS == 0 && !pc_stopping &&
        !pc_adapter_present(pc_adapter_path)) {
        // There is no radio left to switch off, and closing the transport can wait for ever for a command that a
        // missing adapter never finishes (seen on Windows): just end.
        printf("[pc] the adapter is gone (unplugged?); stopping\n");
        pc_stopping  = true;
        pc_exit_code = PC_EXIT_GONE;
        pc_leave_run_loop();
        return;
    }
    pc_report_hearing();
#if BLUETEETH_USB_LINK
    if (pc_tunnel && !pc_link_started && pc_poll_count * PC_POLL_MS >= PC_LINK_WAIT_MS) {
        pc_start_link(); // the radio is off or slow: the service is still waiting
    }
#endif
    btstack_run_loop_set_timer(timer, PC_POLL_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Commands ("pc ..." lines)
// =============================================================================

static void pc_print_stats(void)
{
    pc_connect_stats_t stats;
    pc_connect_get_stats(&stats);
    printf("[pc] connect method %s: %lu started, %lu connected, %lu failed, last took %lu ms\n",
           pc_connect_method_name(pc_connect_method()), (unsigned long)stats.started,
           (unsigned long)stats.connected, (unsigned long)stats.failed, (unsigned long)stats.last_ms);
}

// "none", or an address like AA:BB:CC:DD:EE:FF.
static void pc_set_shared_address(const char *text)
{
    bd_addr_t address;
    if (!storage_ready()) {
        return;
    }
    if (strcmp(text, "none") == 0) {
        storage_delete(PC_SHARED_ADDRESS_TAG);
    } else if (sscanf_bd_addr(text, address)) {
        storage_set(PC_SHARED_ADDRESS_TAG, address, BD_ADDR_LEN);
    } else {
        printf("[pc] pc shared <AA:BB:CC:DD:EE:FF | none>\n");
        return;
    }
    printf("[pc] shared address %s\n", strcmp(text, "none") == 0 ? "removed" : "stored");
    pc_address_recheck();
}

// Lost-event check: counts from the transport, and a loop that stops and starts scanning (no presses needed).
static void pc_print_usb_stats(void)
{
    pc_transport_usb_stats_t s;
    pc_transport_usb_stats(&s);
    printf("[usb] event pipe packet size %u; %lu reads, %lu joined, %lu cut; %lu events came behind a first one, %lu of "
           "them command answers; %lu commands sent, %lu answers seen\n",
           (unsigned)s.packet_size, (unsigned long)s.reads, (unsigned long)s.joined, (unsigned long)s.odd,
           (unsigned long)s.later_events, (unsigned long)s.later_answers, (unsigned long)s.commands_sent,
           (unsigned long)s.answers_seen);
}

static btstack_timer_source_t pc_scan_loop_timer;
static int                    pc_scan_loop_left;  // half-steps still to do: stop, start, stop, start...
static bool                   pc_scan_loop_stopped;

static void pc_on_scan_loop(btstack_timer_source_t *timer)
{
    if (pc_scan_loop_left <= 0) {
        gap_start_scan(); // leave scanning on, as hid_le.c has it
        printf("[pc] scan loop done\n");
        pc_print_usb_stats();
        return;
    }
    if (pc_scan_loop_stopped) {
        gap_start_scan();
    } else {
        gap_stop_scan();
    }
    pc_scan_loop_stopped = !pc_scan_loop_stopped;
    pc_scan_loop_left--;
    btstack_run_loop_set_timer(timer, PC_SCAN_LOOP_STEP_MS);
    btstack_run_loop_add_timer(timer);
}

static void pc_start_scan_loop(int cycles)
{
    pc_scan_loop_left    = cycles * 2;
    pc_scan_loop_stopped = false;
    printf("[pc] scan loop: %d stop/start cycles\n", cycles);
    btstack_run_loop_set_timer_handler(&pc_scan_loop_timer, &pc_on_scan_loop);
    btstack_run_loop_set_timer(&pc_scan_loop_timer, PC_SCAN_LOOP_STEP_MS);
    btstack_run_loop_add_timer(&pc_scan_loop_timer);
}

static void pc_on_command(const char *text)
{
    pc_connect_method_t method;
    if (strcmp(text, "quit") == 0) {
        pc_stop(PC_EXIT_OK);
    } else if (strncmp(text, "method ", 7) == 0 && pc_connect_parse_method(text + 7, &method)) {
        pc_connect_set_method(method);
        printf("[pc] reconnect method: %s\n", pc_connect_method_name(method));
    } else if (strcmp(text, "method") == 0) {
        printf("[pc] reconnect method: %s\n", pc_connect_method_name(pc_connect_method()));
    } else if (strncmp(text, "shared ", 7) == 0) {
        // Test only: stands in for the service pushing the shared identity (its address only, no keys).
        pc_set_shared_address(text + 7);
    } else if (strcmp(text, "usb") == 0) {
        pc_print_usb_stats();
    } else if (strcmp(text, "usb reset") == 0) {
        pc_transport_usb_stats_reset();
        printf("[usb] counts cleared\n");
    } else if (strcmp(text, "usblog on") == 0 || strcmp(text, "usblog off") == 0) {
        pc_transport_usb_log_set(strcmp(text, "usblog on") == 0);
        printf("[usb] log %s\n", text + 7);
    } else if (strncmp(text, "connectloop ", 12) == 0 && atoi(text + 12) > 0) {
        pc_trace_connect_loop(atoi(text + 12));
    } else if (strcmp(text, "trace") == 0) {
        pc_trace_print_devices("devices heard since the last reset");
    } else if (strcmp(text, "capture on") == 0 || strcmp(text, "capture off") == 0) {
        pc_trace_capture_set(strcmp(text, "capture on") == 0);
        printf("[trace] capture %s\n", text + 8);
#if !BLUETEETH_USB_LINK
        // Tests of the reconnect methods, for the stage 1 build only: the tunnel variant has no "wait" to loop, and
        // must always answer a device the service chose it for.
    } else if (strncmp(text, "waitloop ", 9) == 0 && atoi(text + 9) > 0) {
        pc_connect_wait_loop(atoi(text + 9));
    } else if (strcmp(text, "states") == 0) {
        pc_connect_read_states();
    } else if (strcmp(text, "ignore on") == 0 || strcmp(text, "ignore off") == 0) {
        pc_connect_set_ignore(strcmp(text, "ignore on") == 0);
        printf("[pc] adverts of bonded devices are %s\n", strcmp(text, "ignore on") == 0 ? "ignored (scanning only)" : "answered");
#endif
    } else if (strcmp(text, "trace reset") == 0) {
        pc_trace_reset();
        printf("[trace] counts cleared\n");
    } else if (strncmp(text, "scanloop ", 9) == 0 && atoi(text + 9) > 0) {
        pc_start_scan_loop(atoi(text + 9));
    } else if (strcmp(text, "stats") == 0) {
        pc_print_stats();
    } else if (strcmp(text, "stats reset") == 0) {
        pc_connect_reset_stats();
        printf("[pc] connect counts cleared\n");
    } else {
        printf("[pc] commands: pc quit | pc method direct|list|retry | pc stats [reset] | pc usb [reset] | pc usblog on|off | pc scanloop N"
#if !BLUETEETH_USB_LINK
               " | pc ignore on|off"
#endif
               "\n");
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type == HCI_EVENT_PACKET && hci_event_packet_get_type(packet) == HCI_EVENT_COMMAND_COMPLETE &&
        size >= PC_READ_VERSION_SIZE && hci_event_command_complete_get_command_opcode(packet) == PC_OPCODE_READ_VERSION) {
        // What the adapter itself reports, before and after the firmware is loaded.
        uint16_t revision   = little_endian_read_16(packet, PC_READ_VERSION_REVISION_AT);
        uint16_t subversion = little_endian_read_16(packet, PC_READ_VERSION_SUBVERSION_AT);
        printf("[pc] adapter reports: HCI revision 0x%04x, LMP subversion 0x%04x\n", (unsigned)revision,
               (unsigned)subversion);
        if (subversion == PC_REALTEK_ROM_SUBVERSION &&
            (revision == PC_REALTEK_8761A_REVISION || revision == PC_REALTEK_8761C_REVISION)) {
            printf("[pc] FAILED: this adapter has another chip than the RTL8761B its USB ID stands for; its firmware "
                   "is not loaded\n");
            pc_exit_code = PC_EXIT_CHIP;
            pc_leave_run_loop();
        }
        return;
    }
    if (packet_type != HCI_EVENT_PACKET || hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE) {
        return;
    }
    switch (btstack_event_state_get_state(packet)) {
    case HCI_STATE_INITIALIZING:
        if (!pc_stopping) {
            pc_arm_watch(PC_START_LIMIT_MS, &pc_on_start_overdue); // also when it is switched on later
        }
        break;
    case HCI_STATE_WORKING:
        btstack_run_loop_remove_timer(&pc_watch_timer);

        printf("[pc] radio on\n");
        {
            pico_unique_board_id_t serial;
            pico_get_unique_board_id(&serial); // makes and keeps the serial the first time
        }
#if BLUETEETH_USB_LINK
        pc_start_link(); // now the serial in NODE_BOARD can be made
#endif
        break;
    case HCI_STATE_OFF:
        printf("[pc] radio off\n");
        if (pc_stopping) {
            pc_leave_run_loop();
        } else if (!radio_enabled()) {
            btstack_run_loop_remove_timer(&pc_watch_timer); // switched off while it was starting
        }
        break;
    default:
        break;
    }
}

// The version in the firmware file about to be loaded (the file's, not yet the adapter's: the adapter reports its
// own in pc_on_hci_event once it is running).
static void pc_print_firmware_file_version(const char *firmware)
{
    char path[PC_STORAGE_PATH_MAX];
    (void)firmware;
    snprintf(path, sizeof path, "%s", pc_firmware_path);
    FILE *file = fopen(path, "rb");
    if (file == NULL) {
        return;
    }
    uint8_t header[PC_FIRMWARE_HEADER_SIZE];
    if (fread(header, 1, sizeof header, file) == sizeof header) {
        printf("[pc] firmware file version 0x%08lx\n", (unsigned long)little_endian_read_32(header, PC_FIRMWARE_VERSION_AT));
    }
    fclose(file);
}

// =============================================================================
// Entry point
// =============================================================================

typedef struct {
    const char *adapter;
    const char *data;
    const char *firmware; // folder with the two Realtek files; the program's own folder if not given
    const char *method;
    const char *connect_window; // "half" (default) or "full"
    const char *input_file; // lines appended to this file are typed commands (tests)
    const char *run_seconds;
    const char *log;    // the program's text goes to this file
    bool        tunnel; // talk to the service on standard input and output
} pc_options_t;

static void pc_print_usage(void)
{
    printf("usage: blueteeth-pc --adapter <device path> --data <folder> [--firmware <folder>] [--log <file>]\n"
           "                    [--method direct|list|retry] [--connect-window half|full] [--run-seconds N]\n"
           "                    [--input-file <file>]\n"
#if BLUETEETH_USB_LINK
           "       blueteeth-pc --tunnel --adapter <device path> --data <folder> [--firmware <folder>] [--log <file>]\n"
#endif
           "  --adapter  the adapter's device path, as listed when it is not given\n"
           "  --data     this node's own folder for its pairing and settings (kept private, never synced)\n"
           "  --firmware folder with %s and %s (default: this program's folder)\n"
           "  --log      the program's text is added to this file (made owner-only), not printed\n"
           "  --method   how a bonded device is reconnected (default direct) (tests)\n"
           "  --connect-window half|full  how long the radio listens while connecting (default half) (tests)\n"
           "  --run-seconds  stop by itself after that long (tests)\n"
           "  --input-file   lines added to this file are taken as typed commands (tests)\n"
#ifndef _WIN32
           "or: blueteeth-pc --list-json                  the supported adapters, as JSON\n"
           "    blueteeth-pc --give-back <device path>    gives the adapter back to Linux's own Bluetooth\n"
#endif
#if BLUETEETH_USB_LINK
           "  --tunnel   the service talks to this node in frames on standard input and output; text goes to "
           "standard error (or --log) and there is no console. The options marked (tests) are refused\n"
#endif
           ,
           PC_FIRMWARE_FILE, PC_CONFIG_FILE);
}

static bool pc_parse(int argc, char **argv, pc_options_t *options)
{
    for (int i = 1; i < argc; i++) {
        const char *value = i + 1 < argc ? argv[i + 1] : NULL;
        if (strcmp(argv[i], "--tunnel") == 0) {
            options->tunnel = true;
            continue;
        }
        if (strcmp(argv[i], "--adapter") == 0 && value) {
            options->adapter = value;
        } else if (strcmp(argv[i], "--data") == 0 && value) {
            options->data = value;
        } else if (strcmp(argv[i], "--firmware") == 0 && value) {
            options->firmware = value;
        } else if (strcmp(argv[i], "--method") == 0 && value) {
            options->method = value;
        } else if (strcmp(argv[i], "--connect-window") == 0 && value) {
            options->connect_window = value;
        } else if (strcmp(argv[i], "--input-file") == 0 && value) {
            options->input_file = value;
        } else if (strcmp(argv[i], "--run-seconds") == 0 && value) {
            options->run_seconds = value;
        } else if (strcmp(argv[i], "--log") == 0 && value) {
            options->log = value;
        } else {
            fprintf(stderr, "unknown or incomplete argument: %s\n", argv[i]);
            return false;
        }
        i++;
    }
    return true;
}

// True when --tunnel is anywhere on the command line, whatever else is wrong with it: standard output is then the
// service's, and not even the usage text may go there.
static bool pc_asked_for_tunnel(int argc, char **argv)
{
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--tunnel") == 0) {
            return true;
        }
    }
    return false;
}

// With --tunnel the node does what the service tells it and nothing else: one connect method ("direct"), the usual
// connect window, no end by itself and no commands from a file. The options for the stage 1 tests are refused, not
// ignored, so a wrong start is seen at once. Returns the first one given, or NULL.
static const char *pc_tunnel_refuses(const pc_options_t *options)
{
    if (options->method != NULL) {
        return "--method";
    }
    if (options->connect_window != NULL) {
        return "--connect-window";
    }
    if (options->run_seconds != NULL) {
        return "--run-seconds";
    }
    if (options->input_file != NULL) {
        return "--input-file";
    }
    return NULL;
}

// Sends the program's text (standard output and standard error) to the log file from here on. Standard error is
// closed by this, so a service that never reads it can't hold the node up. Runs after the data folder is open, so
// the log may be in it.
static bool pc_text_to_log(const char *path)
{
    int descriptor = pc_storage_open_log(path);
    if (descriptor < 0) {
        return false;
    }
    if (!pc_os_send_text_to(descriptor)) {
        return false;
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    setvbuf(stderr, NULL, _IONBF, 0);
    char now[32];
    pc_os_date_time(now, sizeof now);
    printf("[pc] log opened %s\n", now);
    return true;
}

static void pc_stack_init(const char *firmware, const char *tlv_path, const char *data_folder)
{
    btstack_memory_init();
    btstack_run_loop_init(pc_os_run_loop());

    void                *tlv_context = NULL;
    const btstack_tlv_t *tlv         = pc_os_open_tlv(tlv_path, &tlv_context);
    btstack_tlv_set_instance(tlv, tlv_context);
    le_device_db_tlv_configure(tlv, tlv_context);

    hci_init(pc_transport_instance(), NULL);
    btstack_chipset_realtek_set_product_id(PC_REALTEK_PRODUCT_ID);
    // By folder, not by file: BTstack only finds this adapter.s entry in its table (which the download needs) when it
    // builds the paths itself, so the files must carry its names, without ".bin".
    btstack_chipset_realtek_set_firmware_folder_path(firmware);
    btstack_chipset_realtek_set_config_folder_path(firmware);
    const char *stock_config = pc_config_path;
    hci_set_chipset(btstack_chipset_realtek_instance());
    hci_enable_custom_pre_init(); // without this the Realtek loader ends before sending the firmware
    hci_set_link_key_db(btstack_link_key_db_tlv_get_instance(tlv, tlv_context));
    hci_set_inquiry_mode(INQUIRY_MODE_RSSI_AND_EIR);
    hci_set_master_slave_policy(HCI_ROLE_MASTER);
    gap_set_default_link_policy_settings(LM_LINK_POLICY_ENABLE_SNIFF_MODE | LM_LINK_POLICY_ENABLE_ROLE_SWITCH);

    // As m1_main.c, which this replaces.
    l2cap_init();
    sm_init();
    sm_set_io_capabilities(IO_CAPABILITY_KEYBOARD_DISPLAY);
    sm_set_authentication_requirements(SM_AUTHREQ_SECURE_CONNECTION | SM_AUTHREQ_BONDING);
    gatt_client_init();
    gap_random_address_set_mode(GAP_RANDOM_ADDRESS_TYPE_OFF);
    hid_classic_init();
    hid_le_init();
#if BLUETEETH_USB_LINK
    switch2_wake_init();
#if BLUETEETH_TV
    tv_node_init();
#endif
#endif
    // The ESP32 build's setting, done here so shared code stays as it is: a 2 s link timeout (hid_le.c).
    gap_set_connection_parameters(PC_SCAN_INTERVAL, pc_connect_window, PC_CONNECTION_MIN, PC_CONNECTION_MAX,
                                  PC_CONNECTION_LATENCY, PC_SUPERVISION_TIMEOUT, 0, 0);
    discovery_init();
    pc_connect_init();
    pc_trace_init();
    pc_address_set_paths(stock_config, data_folder);
    pc_address_init(); // before our own handler: the address is known by the time that one runs

    pc_hci_registration.callback = &pc_on_hci_event;
    hci_add_event_handler(&pc_hci_registration);
}

int main(int argc, char **argv)
{
    pc_os_init();
    setvbuf(stdout, NULL, _IONBF, 0);
    pc_options_t options = {0};
#if BLUETEETH_USB_LINK
    if (pc_asked_for_tunnel(argc, argv)) {
        pc_link_text_to_stderr(); // before anything is printed: standard output is for frames
        pc_tunnel = true;
    }
#else
    if (pc_asked_for_tunnel(argc, argv)) {
        fprintf(stderr, "this build has no tunnel (built without BLUETEETH_PC_TUNNEL)\n");
        return PC_EXIT_USAGE;
    }
#endif
#ifndef _WIN32
    // What blueteeth-winusb does for the service on Windows (service/src/web/adapters.rs).
    if (argc == 2 && strcmp(argv[1], "--list-json") == 0) {
        pc_adapter_list_json();
        return PC_EXIT_OK;
    }
    if (argc == 3 && strcmp(argv[1], "--give-back") == 0) {
        return pc_usb_give_back(argv[2]) ? PC_EXIT_OK : PC_EXIT_ADAPTER;
    }
#endif
    if (!pc_parse(argc, argv, &options)) {
        pc_print_usage();
        return PC_EXIT_USAGE;
    }
    // Before the adapter is looked at: a wrong start by the service must not depend on what is plugged in.
    const char *refused = pc_tunnel ? pc_tunnel_refuses(&options) : NULL;
    if (refused != NULL) {
        fprintf(stderr, "%s is for tests and cannot be used with --tunnel\n", refused);
        pc_print_usage();
        return PC_EXIT_USAGE;
    }

    if (options.adapter == NULL) {
        int found = pc_adapter_list();
        if (found == 0) {
            printf("no supported adapter (" PC_ADAPTER_MODELS_TEXT ") is plugged in\n");
        }
        pc_print_usage();
        return PC_EXIT_USAGE;
    }
    if (options.data == NULL) {
        fprintf(stderr, "--data <folder> is required\n");
        pc_print_usage();
        return PC_EXIT_USAGE;
    }
    pc_connect_method_t method = PC_CONNECT_DIRECT;
    if (options.method != NULL && !pc_connect_parse_method(options.method, &method)) {
        fprintf(stderr, "--method must be direct, list or retry\n");
        return PC_EXIT_USAGE;
    }
    int run_seconds = options.run_seconds != NULL ? atoi(options.run_seconds) : 0;

    if (options.connect_window != NULL) {
        if (strcmp(options.connect_window, "full") == 0) {
            pc_connect_window = PC_SCAN_WINDOW_FULL;
        } else if (strcmp(options.connect_window, "half") != 0) {
            fprintf(stderr, "--connect-window must be half or full\n");
            return PC_EXIT_USAGE;
        }
    }

    pc_adapter_status_t adapter = pc_adapter_check(options.adapter);
    if (adapter != PC_ADAPTER_OK) {
        fprintf(stderr, "cannot use that adapter: %s\n", pc_adapter_status_text(adapter));
        return PC_EXIT_ADAPTER;
    }

    char data[PC_STORAGE_PATH_MAX];
    char firmware[PC_STORAGE_PATH_MAX];
    bool found_folder;
    if (options.firmware != NULL) {
        found_folder = pc_os_full_path(options.firmware, firmware, sizeof firmware);
    } else {
        found_folder = pc_os_program_folder(firmware, sizeof firmware);
    }
    if (!found_folder || !pc_pick_files(firmware)) {
        fprintf(stderr, "%s and %s must be in the firmware folder (--firmware, or beside this program)\n",
                PC_FIRMWARE_FILE, PC_CONFIG_FILE);
        return PC_EXIT_FILES;
    }

    // The data folder is made (and closed to other accounts) only after the adapter is known to be usable, and the
    // locks are taken before anything is opened.
    if (!pc_storage_lock(PC_LOCK_ADAPTER, options.adapter)) {
        fprintf(stderr, "another copy of this program is already using that adapter; not starting\n");
        return PC_EXIT_SECOND;
    }
    if (!pc_storage_open_folder(options.data, data, sizeof data)) {
        return PC_EXIT_FILES;
    }
    if (!pc_storage_lock(PC_LOCK_FOLDER, data)) {
        fprintf(stderr, "another copy of this program is already using that data folder; not starting\n");
        return PC_EXIT_SECOND;
    }
    // Everything up to here is a few lines at most, then the program ends: it goes to standard error (or the
    // screen) so whoever started the program sees why. What follows goes on for as long as the node runs.
    if (options.log != NULL && !pc_text_to_log(options.log)) {
        return PC_EXIT_FILES;
    }
    pc_logging = options.log != NULL;

    pc_adapter_allow_only(options.adapter);
    pc_adapter_path = options.adapter;
    pc_os_exact_waits();
    char tlv_path[PC_STORAGE_PATH_MAX];
    if (!pc_path_in(data, PC_TLV_FILE, tlv_path, sizeof tlv_path)) {
        printf("the data folder's name is too long\n");
        return PC_EXIT_FILES;
    }

    printf("[pc] Blueteeth PC node%s\n", pc_tunnel ? ", tunnel to the service" : "");
    printf("[pc] connect window: %s (scan interval 0x%04x, window 0x%04x)\n",
           pc_connect_window == PC_SCAN_WINDOW_FULL ? "full" : "half", (unsigned)PC_SCAN_INTERVAL,
           (unsigned)pc_connect_window);
    pc_print_firmware_file_version(firmware);
    pc_stack_init(firmware, tlv_path, data);
    pc_connect_set_method(method);
    pc_os_watch_for_stop();
#if BLUETEETH_USB_LINK
    if (pc_tunnel) {
        pc_link_set_on_closed(&pc_on_link_closed);
    }
#endif
    if (!pc_tunnel) {
        pc_stdin_set_command_handler(&pc_on_command);
        if (options.input_file != NULL) {
            pc_stdin_follow_file(options.input_file);
        }
        console_init();
    }

    btstack_run_loop_set_timer_handler(&pc_poll_timer, &pc_on_poll);
    btstack_run_loop_set_timer(&pc_poll_timer, PC_POLL_MS);
    btstack_run_loop_add_timer(&pc_poll_timer);
    if (radio_enabled()) { // switched off, it isn't started, and the node waits for the service
        pc_arm_watch(PC_START_LIMIT_MS, &pc_on_start_overdue);
    }
    radio_start();
    if (run_seconds > 0) {
        static btstack_timer_source_t run_timer;
        btstack_run_loop_set_timer_handler(&run_timer, &pc_on_run_time_up);
        btstack_run_loop_set_timer(&run_timer, (uint32_t)run_seconds * 1000);
        btstack_run_loop_add_timer(&run_timer);
    }
    btstack_run_loop_execute();

    printf("[pc] stopped\n");
    return pc_exit_code;
}
