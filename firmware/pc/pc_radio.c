// RADIO_STATS once a second. See pc_radio.h.

// =============================================================================
// Includes
// =============================================================================

#include "pc_radio.h"

#include <string.h>

#include "btstack.h"
#include "pc_hearing.h"
#include "pc_os.h"
#include "radio.h"
#if BLUETEETH_USB_LINK
#include "tunnel_msg.h"
#include "tunnel_node.h"
#endif

#if BLUETEETH_USB_LINK

// =============================================================================
// Constants and state
// =============================================================================

enum {
    PC_RADIO_EVERY_MS = 1000,

    PC_RADIO_MAP_UNKNOWN = 0,
    PC_RADIO_MAP_LE      = 1,
    PC_RADIO_MAP_CLASSIC = 2,

    PC_RADIO_READ_AFH_MAP = HCI_OPCODE(OGF_STATUS_PARAMETERS, 0x06), // not among BTstack's commands
};

// Connection handle; answered by status, handle, AFH mode, the 79 channels (10 bytes).
static const hci_cmd_t pc_radio_read_afh_map = {PC_RADIO_READ_AFH_MAP, "H"};

// The last map read of each device's connection.
typedef struct {
    uint8_t  kind;
    uint16_t handle;
    uint8_t  map[PC_HEARING_MAP_LENGTH];
} pc_radio_map_t;

static pc_radio_map_t                         pc_radio_maps[PC_HEARING_MAX_LINKS];
static uint8_t                                pc_radio_next; // whose map is read next
static uint32_t                               pc_radio_sent_at;
static btstack_packet_callback_registration_t pc_radio_events;
static bool                                   pc_radio_started;

// =============================================================================
// Helpers
// =============================================================================

static void pc_radio_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET || size < 5) {
        return;
    }
    if (packet[0] == HCI_EVENT_DISCONNECTION_COMPLETE) {
        uint16_t handle = little_endian_read_16(packet, 3);
        for (int i = 0; i < PC_HEARING_MAX_LINKS; i++) {
            if (pc_radio_maps[i].handle == handle) {
                pc_radio_maps[i].kind = PC_RADIO_MAP_UNKNOWN; // the next connection can get the same handle
            }
        }
        return;
    }
    if (packet[0] != HCI_EVENT_COMMAND_COMPLETE || size < 13) {
        return;
    }
    // Code, length, commands allowed, opcode (2), status, handle (2), then the map, for Classic after the mode.
    uint16_t opcode  = little_endian_read_16(packet, 3);
    bool     classic = opcode == PC_RADIO_READ_AFH_MAP;
    if ((!classic && opcode != HCI_OPCODE_HCI_LE_READ_CHANNEL_MAP) || packet[5] != ERROR_CODE_SUCCESS ||
        (classic && (size < 19 || packet[8] == 0))) { // mode 0: it doesn't adapt its channels, so there is no map
        return;
    }
    uint16_t handle = little_endian_read_16(packet, 6);
    for (uint8_t dev = 0; dev < PC_HEARING_MAX_LINKS; dev++) {
        tunnel_node_link_t link;
        if (tunnel_node_link(dev, &link) && link.handle == handle && link.classic == classic) {
            pc_radio_map_t *map = &pc_radio_maps[dev];
            memset(map, 0, sizeof *map);
            map->kind   = classic ? PC_RADIO_MAP_CLASSIC : PC_RADIO_MAP_LE;
            map->handle = handle;
            memcpy(map->map, &packet[classic ? 9 : 8], classic ? 10 : 5);
            return;
        }
    }
}

// Asks for one device's map, in turn: one small command a second, however many devices there are.
static void pc_radio_ask_map(void)
{
    if (!hci_can_send_command_packet_now()) {
        return;
    }
    for (int i = 0; i < PC_HEARING_MAX_LINKS; i++) {
        uint8_t dev   = pc_radio_next;
        pc_radio_next = (uint8_t)((pc_radio_next + 1) % PC_HEARING_MAX_LINKS);
        tunnel_node_link_t link;
        if (tunnel_node_link(dev, &link)) {
            hci_send_cmd(link.classic ? &pc_radio_read_afh_map : &hci_le_read_channel_map, link.handle);
            return;
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_radio_poll(uint32_t uptime_ms)
{
    if (uptime_ms - pc_radio_sent_at < PC_RADIO_EVERY_MS || !radio_enabled() ||
        hci_get_state() != HCI_STATE_WORKING) {
        return;
    }
    pc_radio_sent_at = uptime_ms;
    if (!pc_radio_started) {
        pc_radio_started         = true;
        pc_radio_events.callback = &pc_radio_on_event;
        hci_add_event_handler(&pc_radio_events);
    }
    pc_hearing_live_t live;
    pc_hearing_live(pc_os_ticks_ms(), &live);
    pc_hearing_link_t links[PC_HEARING_MAX_LINKS];
    uint8_t           count = 0;
    for (uint8_t dev = 0; dev < PC_HEARING_MAX_LINKS; dev++) {
        tunnel_node_link_t link;
        if (!tunnel_node_link(dev, &link)) {
            continue;
        }
        pc_hearing_link_t *out = &links[count++];
        memset(out, 0, sizeof *out);
        out->dev      = dev;
        out->interval = link.interval;
        out->handle   = link.handle;
        if (pc_radio_maps[dev].kind != PC_RADIO_MAP_UNKNOWN && pc_radio_maps[dev].handle == link.handle) {
            out->map_kind = pc_radio_maps[dev].kind;
            memcpy(out->map, pc_radio_maps[dev].map, sizeof out->map);
        }
    }
    uint8_t payload[PC_HEARING_HEAD + PC_HEARING_MAX_LINKS * PC_HEARING_LINK];
    size_t  length = pc_hearing_encode(&live, links, count, payload, sizeof payload);
    if (length > 0) {
        tunnel_node_send_message(TUNNEL_TYPE_RADIO_STATS, payload, length);
    }
    pc_radio_ask_map();
}

#else

void pc_radio_poll(uint32_t uptime_ms)
{
    (void)uptime_ms; // no service to tell
}

#endif // BLUETEETH_USB_LINK
