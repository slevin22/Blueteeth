// RADIO_STATS while the Radio page is open. See radio_watch.h.

// =============================================================================
// Includes
// =============================================================================

#include "radio_watch.h"

#include <stdarg.h>
#include <stdbool.h>
#include <string.h>

#include "bt_capture.h"
#include "btstack.h"
#include "hci_dump.h"
#include "hid_le.h"
#include "radio.h"
#include "radio_counts.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    RADIO_WATCH_EVERY_MS = 1000,

    RADIO_WATCH_MAP_UNKNOWN = 0,
    RADIO_WATCH_MAP_LE      = 1,
    RADIO_WATCH_MAP_CLASSIC = 2,

    RADIO_WATCH_READ_AFH_MAP = HCI_OPCODE(OGF_STATUS_PARAMETERS, 0x06), // not among BTstack's commands
};

// Connection handle; answered by status, handle, AFH mode, the 79 channels (10 bytes).
static const hci_cmd_t radio_watch_read_afh_map = {RADIO_WATCH_READ_AFH_MAP, "H"};

// The last map read of each device's connection.
typedef struct {
    uint8_t  kind;
    uint16_t handle;
    uint8_t  map[RADIO_COUNTS_MAP_LENGTH];
} radio_watch_map_t;

static radio_watch_map_t                      radio_watch_maps[RADIO_COUNTS_MAX_LINKS];
static uint8_t                                radio_watch_next; // whose map is read next
static uint32_t                               radio_watch_until; // when it stops, if nobody asks again
static btstack_packet_callback_registration_t radio_watch_events;
static btstack_timer_source_t                 radio_watch_timer;
static bool                                   radio_watch_running;
static bool                                   radio_watch_tapped; // bt_capture.c wants the packets

// =============================================================================
// Helpers
// =============================================================================

static void radio_watch_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET || size < 5) {
        return;
    }
    if (packet[0] == HCI_EVENT_DISCONNECTION_COMPLETE) {
        uint16_t handle = little_endian_read_16(packet, 3);
        for (int i = 0; i < RADIO_COUNTS_MAX_LINKS; i++) {
            if (radio_watch_maps[i].handle == handle) {
                radio_watch_maps[i].kind = RADIO_WATCH_MAP_UNKNOWN; // the next connection can get the same handle
            }
        }
        return;
    }
    if (packet[0] != HCI_EVENT_COMMAND_COMPLETE || size < 13) {
        return;
    }
    // Code, length, commands allowed, opcode (2), status, handle (2), then the map, for Classic after the mode.
    uint16_t opcode  = little_endian_read_16(packet, 3);
    bool     classic = opcode == RADIO_WATCH_READ_AFH_MAP;
    if ((!classic && opcode != HCI_OPCODE_HCI_LE_READ_CHANNEL_MAP) || packet[5] != ERROR_CODE_SUCCESS ||
        (classic && (size < 19 || packet[8] == 0))) { // mode 0: it doesn't adapt its channels, so there is no map
        return;
    }
    uint16_t handle = little_endian_read_16(packet, 6);
    for (uint8_t dev = 0; dev < RADIO_COUNTS_MAX_LINKS; dev++) {
        tunnel_node_link_t link;
        if (tunnel_node_link(dev, &link) && link.handle == handle && link.classic == classic) {
            radio_watch_map_t *map = &radio_watch_maps[dev];
            memset(map, 0, sizeof *map);
            map->kind   = classic ? RADIO_WATCH_MAP_CLASSIC : RADIO_WATCH_MAP_LE;
            map->handle = handle;
            memcpy(map->map, &packet[classic ? 9 : 8], classic ? 10 : 5);
            return;
        }
    }
}

// Asks for one device's map, in turn: one small command a second, however many devices there are.
static void radio_watch_ask_map(void)
{
    if (!hci_can_send_command_packet_now()) {
        return;
    }
    for (int i = 0; i < RADIO_COUNTS_MAX_LINKS; i++) {
        uint8_t dev   = radio_watch_next;
        radio_watch_next = (uint8_t)((radio_watch_next + 1) % RADIO_COUNTS_MAX_LINKS);
        tunnel_node_link_t link;
        if (tunnel_node_link(dev, &link)) {
            hci_send_cmd(link.classic ? &radio_watch_read_afh_map : &hci_le_read_channel_map, link.handle);
            return;
        }
    }
}

// The packets come from BTstack's packet log, which is there only while this runs. The PC node has its own USB
// transport, which hands them over itself (it also knows which events came together: pc_transport.c), and the
// builds that trace Bluetooth use the log for that.
#if !BLUETEETH_PC && !BLUETEETH_TRACE_HID_START && !BLUETEETH_HCI_TRACE && !BLUETEETH_DEBUG_HCI_DUMP
static void radio_watch_packet(uint8_t type, uint8_t in, uint8_t *packet, uint16_t length)
{
    bt_capture_packet(type, in, packet, length);
    if (type == HCI_ACL_DATA_PACKET) {
        radio_counts_acl(in == 0, packet, length);
    } else if (type == HCI_EVENT_PACKET && in != 0) {
        radio_counts_event(packet, length, false, btstack_run_loop_get_time_ms());
    } else if (type == HCI_COMMAND_DATA_PACKET) {
        radio_counts_command(packet, length);
    }
}

static void radio_watch_message(int level, const char *format, va_list args)
{
    (void)level; // as without a packet log: said nowhere
    (void)format;
    (void)args;
}

static void radio_watch_hook(void)
{
    static const hci_dump_t log = {
        .log_packet  = &radio_watch_packet,
        .log_message = &radio_watch_message,
    };
    hci_dump_init(radio_watch_running || radio_watch_tapped ? &log : NULL);
}
#else
static void radio_watch_hook(void) {}
#endif

static void radio_watch_stop(void)
{
    radio_watch_running = false;
    btstack_run_loop_remove_timer(&radio_watch_timer);
    hci_remove_event_handler(&radio_watch_events);
    radio_watch_hook();
    radio_counts_stop();
}

static void radio_watch_send(void)
{
    radio_counts_t counts;
    radio_counts_take(btstack_run_loop_get_time_ms(), &counts);
    radio_counts_link_t links[RADIO_COUNTS_MAX_LINKS];
    uint8_t             count = 0;
    for (uint8_t dev = 0; dev < RADIO_COUNTS_MAX_LINKS; dev++) {
        tunnel_node_link_t link;
        if (!tunnel_node_link(dev, &link)) {
            continue;
        }
        radio_counts_link_t *out = &links[count++];
        memset(out, 0, sizeof *out);
        out->dev      = dev;
        out->interval = link.interval;
        out->handle   = link.handle;
        if (radio_watch_maps[dev].kind != RADIO_WATCH_MAP_UNKNOWN && radio_watch_maps[dev].handle == link.handle) {
            out->map_kind = radio_watch_maps[dev].kind;
            memcpy(out->map, radio_watch_maps[dev].map, sizeof out->map);
        }
    }
    uint8_t payload[RADIO_COUNTS_HEAD + RADIO_COUNTS_MAX_LINKS * RADIO_COUNTS_LINK];
    size_t  length = radio_counts_encode(&counts, links, count, payload, sizeof payload);
    if (length > 0) {
        tunnel_node_send_message(TUNNEL_TYPE_RADIO_STATS, payload, length);
    }
}

static void radio_watch_tick(btstack_timer_source_t *timer)
{
    if ((int32_t)(btstack_run_loop_get_time_ms() - radio_watch_until) >= 0) {
        radio_watch_stop();
        return;
    }
    if (radio_enabled() && hci_get_state() == HCI_STATE_WORKING) {
        radio_watch_send();
        radio_watch_ask_map();
    }
    btstack_run_loop_set_timer(timer, RADIO_WATCH_EVERY_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void radio_watch_tap(bool on)
{
    radio_watch_tapped = on;
    radio_watch_hook();
}

void radio_watch(uint8_t seconds)
{
    if (seconds == 0) {
        if (radio_watch_running) {
            radio_watch_stop();
        }
        return;
    }
    uint32_t now      = btstack_run_loop_get_time_ms();
    radio_watch_until = now + seconds * 1000u;
    if (radio_watch_running) {
        return;
    }
    radio_watch_running = true;
    memset(radio_watch_maps, 0, sizeof radio_watch_maps); // disconnections weren't seen meanwhile
    radio_counts_scan_t scan;
    scan.listening = hid_le_scanning(&scan.interval, &scan.window);
    radio_counts_start(now, &scan);
    radio_watch_hook();
    radio_watch_events.callback = &radio_watch_on_event;
    hci_add_event_handler(&radio_watch_events);
    btstack_run_loop_set_timer_handler(&radio_watch_timer, &radio_watch_tick);
    btstack_run_loop_set_timer(&radio_watch_timer, RADIO_WATCH_EVERY_MS);
    btstack_run_loop_add_timer(&radio_watch_timer);
}
