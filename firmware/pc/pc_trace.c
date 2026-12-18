/*
 * Tracing a connect on the PC node. See pc_trace.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include <windows.h> // first: btstack.h defines ARRAYSIZE too

#include "pc_trace.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "pc_connect.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_TRACE_MAX_DEVICES = 24,
    PC_TRACE_SCAN_MS     = 2000, // each scan, before and after the connect
    PC_TRACE_CONNECT_MS  = 1000, // the same limit as a retry
    PC_TRACE_CAPTURE_MS  = 25000, // how long after a connect starts the devices are counted again

    // The scan hid_le.c starts with (HID_LE_SCAN_*): active, 48 / 48, all advertisements.
    PC_TRACE_SCAN_ACTIVE   = 1,
    PC_TRACE_SCAN_INTERVAL = 48,
    PC_TRACE_SCAN_WINDOW   = 48,
    PC_TRACE_SCAN_FILTER   = 0,
};

#define PC_TRACE_NO_TIME UINT32_MAX // no advert heard yet


// Locally administered (bit 1 of the first byte), so no manufacturer's device has it.
static const uint8_t PC_TRACE_FAKE_ADDRESS[BD_ADDR_LEN] = {0x02, 0x00, 0x00, 0x00, 0x00, 0x01};

typedef enum {
    PC_TRACE_IDLE,
    PC_TRACE_SCAN_BEFORE, // scanning, about to connect
    PC_TRACE_CONNECTING,  // the 1 s limit
    PC_TRACE_SCAN_AFTER,  // scanning again, about to report
} pc_trace_phase_t;

// =============================================================================
// State
// =============================================================================

typedef struct {
    uint8_t  address[BD_ADDR_LEN]; // only for matching within this run; never printed
    uint8_t  event_type;
    uint8_t  address_type;
    int8_t   rssi;
    uint32_t count;
} pc_trace_device_t;

static pc_trace_device_t pc_trace_devices[PC_TRACE_MAX_DEVICES];
static uint32_t          pc_trace_device_count;
static pc_trace_device_t pc_trace_snapshot[PC_TRACE_MAX_DEVICES]; // the table when a connect started
static uint32_t          pc_trace_snapshot_count;
static uint32_t          pc_trace_adverts;     // all adverts since the last mark
static uint32_t          pc_trace_mark_ms;      // when counting began
static uint32_t          pc_trace_first_ms = PC_TRACE_NO_TIME; // time of the first advert after the mark

static btstack_packet_callback_registration_t pc_trace_events;
static btstack_timer_source_t                 pc_trace_timer;
static btstack_timer_source_t                 pc_trace_capture_timer;
static bool                                   pc_trace_capture;        // pc capture on
static bool                                   pc_trace_capture_window; // the 25 s after a connect started
static pc_trace_phase_t                       pc_trace_phase;
static int                                    pc_trace_cycle;
static int                                    pc_trace_cycles;
static uint32_t                               pc_trace_before_adverts;
static uint32_t                               pc_trace_before_devices;
static int                                    pc_trace_quiet_cycles; // after the connect: nothing, or under half

// =============================================================================
// Helpers
// =============================================================================

static void pc_trace_say(const char *what)
{
    SYSTEMTIME now;
    GetLocalTime(&now);
    printf("[trace %02u:%02u:%02u.%03u] %s\n", now.wHour, now.wMinute, now.wSecond, now.wMilliseconds, what);
}

static void pc_trace_start_counting(void)
{
    pc_trace_adverts            = 0;
    pc_trace_first_ms           = PC_TRACE_NO_TIME;
    pc_trace_mark_ms            = btstack_run_loop_get_time_ms();
    for (uint32_t i = 0; i < pc_trace_device_count; i++) {
        pc_trace_devices[i].count = 0;
    }
}

// The same call hid_le.c makes to scan.
static void pc_trace_scan(void)
{
    gap_set_scan_params(PC_TRACE_SCAN_ACTIVE, PC_TRACE_SCAN_INTERVAL, PC_TRACE_SCAN_WINDOW, PC_TRACE_SCAN_FILTER);
    gap_start_scan();
}

static uint32_t pc_trace_heard_devices(void)
{
    uint32_t heard = 0;
    for (uint32_t i = 0; i < pc_trace_device_count; i++) {
        if (pc_trace_devices[i].count > 0) {
            heard++;
        }
    }
    return heard;
}

static void pc_trace_report_scan(const char *which, uint32_t *adverts, uint32_t *devices)
{
    char text[160];
    *adverts = pc_trace_adverts;
    *devices = pc_trace_heard_devices();
    if (pc_trace_first_ms == PC_TRACE_NO_TIME) {
        snprintf(text, sizeof text, "cycle %d, scan %s: %lu adverts from %lu devices, none heard", pc_trace_cycle + 1,
                 which, (unsigned long)*adverts, (unsigned long)*devices);
    } else {
        snprintf(text, sizeof text, "cycle %d, scan %s: %lu adverts from %lu devices, first after %lu ms",
                 pc_trace_cycle + 1, which, (unsigned long)*adverts, (unsigned long)*devices,
                 (unsigned long)pc_trace_first_ms);
    }
    pc_trace_say(text);
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_trace_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET || size == 0 ||
        hci_event_packet_get_type(packet) != GAP_EVENT_ADVERTISING_REPORT) {
        return;
    }
    bd_addr_t address;
    gap_event_advertising_report_get_address(packet, address);
    pc_trace_device_t *device = NULL;
    for (uint32_t i = 0; i < pc_trace_device_count; i++) {
        if (memcmp(pc_trace_devices[i].address, address, BD_ADDR_LEN) == 0) {
            device = &pc_trace_devices[i];
            break;
        }
    }
    if (device == NULL && pc_trace_device_count < PC_TRACE_MAX_DEVICES) {
        device = &pc_trace_devices[pc_trace_device_count++];
        memcpy(device->address, address, BD_ADDR_LEN);
        device->count = 0;
    }
    pc_trace_adverts++;
    if (pc_trace_first_ms == PC_TRACE_NO_TIME) {
        pc_trace_first_ms = btstack_run_loop_get_time_ms() - pc_trace_mark_ms;
    }
    if (device != NULL) {
        device->event_type   = gap_event_advertising_report_get_advertising_event_type(packet);
        device->address_type = gap_event_advertising_report_get_address_type(packet);
        device->rssi         = (int8_t)gap_event_advertising_report_get_rssi(packet);
        device->count++;
    }
}

static void pc_trace_arm(uint32_t ms)
{
    btstack_run_loop_set_timer(&pc_trace_timer, ms);
    btstack_run_loop_add_timer(&pc_trace_timer);
}

static void pc_trace_on_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    char text[160];
    switch (pc_trace_phase) {
    case PC_TRACE_SCAN_BEFORE: {
        pc_trace_report_scan("before", &pc_trace_before_adverts, &pc_trace_before_devices);
        gap_stop_scan();
        uint8_t status = gap_connect(PC_TRACE_FAKE_ADDRESS, BD_ADDR_TYPE_LE_PUBLIC);
        snprintf(text, sizeof text, "cycle %d: scan stopped, connect to an unused address started (status 0x%02x)",
                 pc_trace_cycle + 1, status);
        pc_trace_say(text);
        pc_trace_phase = PC_TRACE_CONNECTING;
        pc_trace_arm(PC_TRACE_CONNECT_MS);
        break;
    }
    case PC_TRACE_CONNECTING:
        gap_connect_cancel();
        pc_trace_scan(); // as hid_le.c's timeout does: cancel, then scan again at once
        pc_trace_start_counting();
        snprintf(text, sizeof text, "cycle %d: cancelled after %d ms, scanning again", pc_trace_cycle + 1,
                 PC_TRACE_CONNECT_MS);
        pc_trace_say(text);
        pc_trace_phase = PC_TRACE_SCAN_AFTER;
        pc_trace_arm(PC_TRACE_SCAN_MS);
        break;
    case PC_TRACE_SCAN_AFTER: {
        uint32_t adverts;
        uint32_t devices;
        pc_trace_report_scan("after", &adverts, &devices);
        if (adverts == 0 || adverts * 2 < pc_trace_before_adverts) {
            pc_trace_quiet_cycles++;
            snprintf(text, sizeof text, "cycle %d: FEWER adverts after the connect (%lu, against %lu before)",
                     pc_trace_cycle + 1, (unsigned long)adverts, (unsigned long)pc_trace_before_adverts);
            pc_trace_say(text);
        }
        pc_trace_cycle++;
        if (pc_trace_cycle >= pc_trace_cycles) {
            snprintf(text, sizeof text, "connect loop done: %d cycles, %d with nothing or under half the adverts after",
                     pc_trace_cycles, pc_trace_quiet_cycles);
            pc_trace_say(text);
            pc_trace_phase = PC_TRACE_IDLE;
            break;
        }
        pc_trace_start_counting(); // the scan is on already: this one is the next cycle's "before"
        pc_trace_phase = PC_TRACE_SCAN_BEFORE;
        pc_trace_arm(PC_TRACE_SCAN_MS);
        break;
    }
    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_trace_init(void)
{
    pc_trace_events.callback = &pc_trace_on_event;
    hci_add_event_handler(&pc_trace_events);
    btstack_run_loop_set_timer_handler(&pc_trace_timer, &pc_trace_on_timer);
}

void pc_trace_connect_loop(int cycles)
{
    if (pc_trace_phase != PC_TRACE_IDLE || cycles <= 0) {
        return;
    }
    pc_trace_cycles       = cycles;
    pc_trace_cycle        = 0;
    pc_trace_quiet_cycles = 0;
    pc_trace_scan();
    pc_trace_start_counting();
    pc_trace_phase = PC_TRACE_SCAN_BEFORE;
    pc_trace_say("connect loop started");
    pc_trace_arm(PC_TRACE_SCAN_MS);
}

void pc_trace_reset(void)
{
    pc_trace_device_count = 0;
    pc_trace_start_counting();
}

static void pc_trace_print_table(const char *title, const pc_trace_device_t *devices, uint32_t device_count)
{
    pc_trace_say(title);
    for (uint32_t i = 0; i < device_count; i++) {
        const pc_trace_device_t *d = &devices[i];
        if (d->count > 0) {
            printf("[trace]   device %c%s: event type %u, address type %u, signal %d dBm, %lu adverts\n",
                   (char)('A' + i % 26), pc_connect_is_target(d->address) ? " (the bonded controller)" : "",
                   (unsigned)d->event_type, (unsigned)d->address_type, (int)d->rssi, (unsigned long)d->count);
        }
    }
}

void pc_trace_print_devices(const char *title)
{
    pc_trace_print_table(title, pc_trace_devices, pc_trace_device_count);
}

// The tables are printed at the end of the window, not when the connect starts: 25 lines of output between the
// advert and the connect command would delay the command and blur the timing being measured.
static void pc_trace_on_capture_end(btstack_timer_source_t *timer)
{
    (void)timer;
    pc_trace_capture_window = false;
    pc_trace_print_table("devices heard before the connect (since the last trace reset)", pc_trace_snapshot,
                         pc_trace_snapshot_count);
    pc_trace_print_devices("devices heard in the 25 s after the connect started");
}

void pc_trace_capture_set(bool on)
{
    pc_trace_capture = on;
}

void pc_trace_connect_started(void)
{
    if (!pc_trace_capture || pc_trace_capture_window) {
        return; // a retry inside the same window is not a new press
    }
    memcpy(pc_trace_snapshot, pc_trace_devices, sizeof pc_trace_snapshot);
    pc_trace_snapshot_count = pc_trace_device_count;
    pc_trace_start_counting();
    pc_trace_capture_window = true;
    btstack_run_loop_set_timer_handler(&pc_trace_capture_timer, &pc_trace_on_capture_end);
    btstack_run_loop_set_timer(&pc_trace_capture_timer, PC_TRACE_CAPTURE_MS);
    btstack_run_loop_add_timer(&pc_trace_capture_timer);
}
