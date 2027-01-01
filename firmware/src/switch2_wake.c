// Waking a sleeping Switch 2. See switch2_wake.h.
//
// BTstack never advertises by itself here, so its advertising commands are sent directly: through BTstack's own calls the random
// address would become the one the node scans and connects with.

// =============================================================================
// Includes
// =============================================================================

#include "switch2_wake.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "hid_le.h"
#include "tunnel_node.h"
#include "tv_node.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    WAKE_TICK_MS   = 20,
    WAKE_SEND_MS   = 3000, // the sleeping console listens only now and then
    WAKE_GIVE_UP   = 50,   // ticks a command may take, its retries included
    WAKE_HEARD_MS  = 1000,
    WAKE_ADV_LEN   = 31,
    WAKE_NONCONN   = 0x03, // ADV_NONCONN_IND: nothing can connect to it
    WAKE_CHANNELS  = 0x07,
    WAKE_FAST_MIN  = 0x20, // 20-40 ms, in 0.625 ms units
    WAKE_FAST_MAX  = 0x40,
    WAKE_SLOW      = 0xA0, // 100 ms: the least a radio before Bluetooth 5 takes for this type
};

typedef enum {
    WAKE_IDLE = 0,
    WAKE_ADDRESS,
    WAKE_PARAMETERS,
    WAKE_DATA,
    WAKE_ENABLE,
    WAKE_SENDING,
    WAKE_DISABLE,
} wake_step_t;

static struct {
    wake_step_t           step;
    bool                  asked;  // the step's command is on its way
    bool                  slow;   // WAKE_SLOW
    bool                  paused; // scanning, for this
    uint8_t               ticks;  // spent on the step
    uint8_t               status; // to tell at the end
    uint32_t              since;
    tunnel_switch2_wake_t wake;
} wake;

static btstack_timer_source_t                 wake_timer;
static btstack_packet_callback_registration_t wake_events;
static uint32_t                               wake_heard_at;
static bool                                   wake_heard_any;

// =============================================================================
// Helpers
// =============================================================================

static void wake_tell(uint8_t status)
{
    tunnel_node_send_message(TUNNEL_TYPE_SWITCH2_WAKE_DONE, &status, 1);
    printf("[wake] %s\n", status == TUNNEL_WAKE_SENT ? "sent" : "not sent");
}

static void wake_advertisement(uint8_t out[WAKE_ADV_LEN])
{
    // Flags; Nintendo's data: its vendor, the controller's product, 0x81 "wake", the console's address reversed.
    static const uint8_t TEMPLATE[WAKE_ADV_LEN] = {0x02, 0x01, 0x06, 0x1B, 0xFF, 0x53, 0x05, 0x01, 0x00, 0x03, 0x7E,
                                                   0x05, 0,    0,    0x00, 0x01, 0x81, 0,    0,    0,    0,    0,
                                                   0,    0x0F};
    memcpy(out, TEMPLATE, WAKE_ADV_LEN);
    little_endian_store_16(out, 12, wake.wake.product_id);
    reverse_bd_addr(wake.wake.host, &out[17]);
}

static void wake_go(wake_step_t step)
{
    wake.step  = step;
    wake.asked = false;
    wake.ticks = 0;
    wake.since = btstack_run_loop_get_time_ms();
}

static void wake_resume_scan(void)
{
    if (wake.paused) {
        wake.paused = false;
        hid_le_pause_scan(false);
    }
}

static void wake_end(uint8_t status)
{
    btstack_run_loop_remove_timer(&wake_timer);
    wake_resume_scan();
    (void)tv_node_stand_aside(false);
    wake_go(WAKE_IDLE);
    wake_tell(status);
}

// Sends the step's command.
static void wake_send_step(void)
{
    uint8_t   data[WAKE_ADV_LEN];
    bd_addr_t none = {0};
    switch (wake.step) {
    case WAKE_ADDRESS:
        hci_send_cmd(&hci_le_set_random_address, wake.wake.address);
        break;
    case WAKE_PARAMETERS:
        hci_send_cmd(&hci_le_set_advertising_parameters, wake.slow ? WAKE_SLOW : WAKE_FAST_MIN,
                     wake.slow ? WAKE_SLOW : WAKE_FAST_MAX, WAKE_NONCONN, BD_ADDR_TYPE_LE_RANDOM, 0, none,
                     WAKE_CHANNELS, 0);
        break;
    case WAKE_DATA:
        wake_advertisement(data);
        hci_send_cmd(&hci_le_set_advertising_data, WAKE_ADV_LEN, data);
        break;
    case WAKE_ENABLE:
    case WAKE_DISABLE:
        hci_send_cmd(&hci_le_set_advertise_enable, wake.step == WAKE_ENABLE);
        break;
    default:
        break;
    }
}

static uint16_t wake_opcode(void)
{
    switch (wake.step) {
    case WAKE_ADDRESS:
        return HCI_OPCODE_HCI_LE_SET_RANDOM_ADDRESS;
    case WAKE_PARAMETERS:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISING_PARAMETERS;
    case WAKE_DATA:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISING_DATA;
    case WAKE_ENABLE:
    case WAKE_DISABLE:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISE_ENABLE;
    default:
        return 0;
    }
}

static void wake_tick(btstack_timer_source_t *timer)
{
    if (hci_get_state() != HCI_STATE_WORKING) {
        wake.paused = false; // the radio starts its scan again itself
        wake_end(TUNNEL_WAKE_RADIO_OFF);
        return;
    }
    if (wake.step == WAKE_SENDING) {
        if (btstack_run_loop_get_time_ms() - wake.since >= WAKE_SEND_MS) {
            wake_go(WAKE_DISABLE);
        }
    } else if (++wake.ticks > WAKE_GIVE_UP) {
        wake_end(wake.step == WAKE_DISABLE ? wake.status : TUNNEL_WAKE_BUSY);
        return;
    }
    bool clear = wake.step != WAKE_ADDRESS || tv_node_stand_aside(true);
    if (wake.step != WAKE_SENDING && !wake.asked && clear && hci_can_send_command_packet_now()) {
        wake.asked = true;
        wake_send_step();
    }
    if (wake.step != WAKE_IDLE) { // the answer can come from inside the call
        btstack_run_loop_remove_timer(timer);
        btstack_run_loop_set_timer(timer, WAKE_TICK_MS);
        btstack_run_loop_add_timer(timer);
    }
}

static void wake_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET || size < 6 || packet[0] != HCI_EVENT_COMMAND_COMPLETE || !wake.asked ||
        little_endian_read_16(packet, 3) != wake_opcode()) {
        return;
    }
    uint8_t status = packet[5];
    if (status == ERROR_CODE_SUCCESS) {
        if (wake.step == WAKE_DISABLE) {
            wake_end(wake.status);
            return;
        }
        if (wake.step == WAKE_ADDRESS) {
            wake_resume_scan();
        }
        wake_go(wake.step + 1);
        return;
    }
    if (wake.step == WAKE_ADDRESS && status == ERROR_CODE_COMMAND_DISALLOWED) {
        // Not while it scans (Core 5.3, Vol 4, Part E, 7.8.4): pause, and ask again until it has stopped.
        if (!wake.paused) {
            wake.paused = hid_le_pause_scan(true);
        }
        wake.asked = false;
        return;
    }
    if (wake.step == WAKE_PARAMETERS && !wake.slow) {
        wake.slow  = true;
        wake.asked = false;
        return;
    }
    printf("[wake] the radio refused step %d (0x%02x)\n", (int)wake.step, status);
    wake_end(TUNNEL_WAKE_REFUSED);
}

// =============================================================================
// Public API
// =============================================================================

void switch2_wake_init(void)
{
    wake_events.callback = &wake_on_event;
    hci_add_event_handler(&wake_events);
}

void switch2_wake(const tunnel_switch2_wake_t *asked)
{
    if (hci_get_state() != HCI_STATE_WORKING) {
        wake_tell(TUNNEL_WAKE_RADIO_OFF);
        return;
    }
    if (wake.step != WAKE_IDLE) {
        wake_tell(TUNNEL_WAKE_BUSY);
        return;
    }
    wake.wake   = *asked;
    wake.slow   = false;
    wake.paused = false;
    wake.status = TUNNEL_WAKE_SENT;
    wake_go(WAKE_ADDRESS);
    btstack_run_loop_set_timer_handler(&wake_timer, &wake_tick);
    btstack_run_loop_set_timer(&wake_timer, 1);
    btstack_run_loop_add_timer(&wake_timer);
}

void switch2_wake_heard(const uint8_t address[6], uint16_t product_id, const uint8_t host[6], int8_t rssi)
{
    uint32_t now = btstack_run_loop_get_time_ms();
    if (wake_heard_any && now - wake_heard_at < WAKE_HEARD_MS) {
        return;
    }
    wake_heard_any = true;
    wake_heard_at  = now;
    uint8_t payload[TUNNEL_SWITCH2_HEARD_LEN];
    memcpy(payload, address, TUNNEL_ADDRESS_LEN);
    little_endian_store_16(payload, 6, product_id);
    memcpy(&payload[8], host, TUNNEL_ADDRESS_LEN);
    payload[14] = (uint8_t)rssi;
    tunnel_node_send_message(TUNNEL_TYPE_SWITCH2_HEARD, payload, sizeof payload);
}
