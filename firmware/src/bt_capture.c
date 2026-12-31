// The steps of Bluetooth connections, while a capture runs. See bt_capture.h.

// =============================================================================
// Includes
// =============================================================================

#include "bt_capture.h"

#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "bt_steps.h"
#include "btstack.h"
#include "radio_watch.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    BT_CAPTURE_WAITING = 32, // a connection's steps come in bursts of about ten
    BT_CAPTURE_SEND_MS = 50,
    BT_CAPTURE_HEAD    = 4,
};

typedef struct {
    uint32_t at_ms;
    uint8_t  kind;
    uint8_t  length;
    uint8_t  bytes[BT_STEPS_MAX];
} bt_capture_step_t;

static bt_capture_step_t     *bt_capture_steps; // BT_CAPTURE_WAITING of them, only while it runs
static uint8_t                bt_capture_first;
static uint8_t                bt_capture_count;
static uint8_t                bt_capture_lost; // since the last one sent, stops at 255
static bool                   bt_capture_running;
static uint32_t               bt_capture_until;
static btstack_timer_source_t bt_capture_timer;

// =============================================================================
// Helpers
// =============================================================================

static void bt_capture_add(uint8_t kind, const uint8_t *bytes, size_t length)
{
    if (length == 0) {
        return;
    }
    if (bt_capture_count == BT_CAPTURE_WAITING) {
        if (bt_capture_lost < UINT8_MAX) {
            bt_capture_lost++;
        }
        return;
    }
    bt_capture_step_t *step =
        &bt_capture_steps[(bt_capture_first + bt_capture_count++) % BT_CAPTURE_WAITING];
    step->at_ms  = btstack_run_loop_get_time_ms();
    step->kind   = kind;
    step->length = (uint8_t)length;
    memcpy(step->bytes, bytes, length);
}

// Sent from here, not from the packet itself: that may be in the middle of anything.
static void bt_capture_tick(btstack_timer_source_t *timer)
{
    uint32_t now = btstack_run_loop_get_time_ms();
    while (bt_capture_count > 0) {
        const bt_capture_step_t *step = &bt_capture_steps[bt_capture_first];
        uint32_t                 ago  = now - step->at_ms;
        uint8_t                  payload[BT_CAPTURE_HEAD + BT_STEPS_MAX];
        little_endian_store_16(payload, 0, ago > UINT16_MAX ? UINT16_MAX : (uint16_t)ago);
        payload[2] = bt_capture_lost;
        payload[3] = step->kind;
        memcpy(&payload[BT_CAPTURE_HEAD], step->bytes, step->length);
        tunnel_node_send_message(TUNNEL_TYPE_CAPTURE_STEP, payload, BT_CAPTURE_HEAD + (size_t)step->length);
        bt_capture_lost  = 0;
        bt_capture_first = (uint8_t)((bt_capture_first + 1) % BT_CAPTURE_WAITING);
        bt_capture_count--;
    }
    if ((int32_t)(now - bt_capture_until) >= 0) {
        bt_capture(0);
        return;
    }
    btstack_run_loop_set_timer(timer, BT_CAPTURE_SEND_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void bt_capture_packet(uint8_t type, uint8_t in, const uint8_t *packet, uint32_t length)
{
    if (!bt_capture_running) {
        return;
    }
    if (type == HCI_EVENT_PACKET && in != 0) {
        bt_capture_add(BT_STEP_EVENT, packet, bt_steps_event(packet, length));
    } else if (type == HCI_COMMAND_DATA_PACKET) {
        bt_capture_add(BT_STEP_COMMAND, packet, bt_steps_command(packet, length));
    } else if (type == HCI_ACL_DATA_PACKET) {
        uint8_t step[BT_STEPS_MAX];
        bt_capture_add(in != 0 ? BT_STEP_SIGNAL_IN : BT_STEP_SIGNAL_OUT, step,
                       bt_steps_signal(packet, length, step));
    }
}

void bt_capture(uint16_t seconds)
{
    bt_capture_until = btstack_run_loop_get_time_ms() + seconds * 1000u;
    if ((seconds > 0) == bt_capture_running) {
        return;
    }
    if (seconds > 0) {
        bt_capture_steps = calloc(BT_CAPTURE_WAITING, sizeof *bt_capture_steps);
        if (bt_capture_steps == NULL) {
            tunnel_node_log(TUNNEL_LOG_WARNING, "no memory left for a capture");
            return;
        }
    }
    bt_capture_running = seconds > 0;
    bt_capture_count   = 0;
    bt_capture_lost    = 0;
    btstack_run_loop_remove_timer(&bt_capture_timer);
    radio_watch_tap(bt_capture_running);
    if (!bt_capture_running) {
        free(bt_capture_steps);
        bt_capture_steps = NULL;
    }
    printf("[capture] %s\n", bt_capture_running ? "on" : "off");
    if (bt_capture_running) {
        btstack_run_loop_set_timer_handler(&bt_capture_timer, &bt_capture_tick);
        btstack_run_loop_set_timer(&bt_capture_timer, BT_CAPTURE_SEND_MS);
        btstack_run_loop_add_timer(&bt_capture_timer);
    }
}
