/*
 * A node plugged into a game console. See console_node.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_node.h"

#include <stdio.h>
#include <string.h>

#include "console_slots.h"
#include "console_usb.h"
#include "le.h"
#include "net_link.h"
#include "node_settings.h"
#include "pico/time.h"
#include "storage.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"
#include "tusb.h"
#include "wifi.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    // A button change is confirmed soon, so the service stops repeating it;
    // the rest now and then, for the delay it works out.
    CONSOLE_ACK_SOON_MS = 10,
    CONSOLE_ACK_REST_MS = 50,

    // What the console wants goes this often at most, as a game's rumble
    // changes all the time; while something rumbles also this often at least,
    // as the service stops what it hears nothing of.
    CONSOLE_OUTPUT_GAP_MS    = 20,
    CONSOLE_OUTPUT_REPEAT_MS = 50,
    CONSOLE_OUTPUT_SIZE      = 1 + CONSOLE_SLOTS * TUNNEL_CONSOLE_OUTPUT_SLOT,
};
_Static_assert((int)CONSOLE_USB_PADS == (int)CONSOLE_SLOTS, "one controller per slot");

// =============================================================================
// State
// =============================================================================

static bool            console_on;
static const console_side_t *console_side; // NULL: nobody is a console's controller here
static console_slots_t console_slots;
static uint32_t        console_loaded[CONSOLE_USB_PADS]; // state in the report being sent
static uint32_t        console_sent[CONSOLE_USB_PADS];   // ...and in the last one the console took

// For CONSOLE_INPUT_ACK: the newest state shown, and when the console took it.
static uint32_t console_shown;
static uint32_t console_shown_us;
static uint32_t console_acked; // the number last confirmed
static uint32_t console_acked_shown;
static uint32_t console_acked_ms;
static bool     console_ack_soon;

static uint8_t  console_output[CONSOLE_OUTPUT_SIZE]; // as the service last heard
static uint32_t console_output_ms;                   // and when

static tunnel_console_status_t console_said; // as the service last heard
static bool                    console_was_lost;
static bool                    console_malformed; // a message was, and that isn't logged yet
static bool                    console_confirming; // the light says the port was switched:
static light_show_t            console_confirm;
static uint32_t                console_confirm_ms; // since then
static uint32_t                console_usb_up_ms; // when the console first took the controllers

// =============================================================================
// Helpers
// =============================================================================

static uint32_t console_now_ms(void)
{
    return to_ms_since_boot(get_absolute_time());
}

bool console_node_load(uint8_t pad, pro_pad_state_t *state)
{
    console_loaded[pad] = console_slots_show(&console_slots, pad, console_now_ms(), state);
    return console_slots.slot[pad].used;
}

static bool console_on_mouse(int16_t *x, int16_t *y, int8_t *wheel)
{
    return console_slots_mouse(&console_slots, x, y, wheel);
}

void console_node_sent(uint8_t pad)
{
    uint32_t number = console_loaded[pad];
    if (number != 0 && number != console_sent[pad]) {
        console_shown    = number;
        console_shown_us = time_us_32();
    }
    console_sent[pad] = number;
}

static tunnel_console_status_t console_status(void)
{
    tunnel_console_status_t status = {
        .attached = console_side->attached(),
        .asleep   = console_side->asleep(),
    };
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        status.asked |= (uint8_t)(console_side->asked(i) ? 1u << i : 0);
    }
    return status;
}

static void console_send_status(void)
{
    uint8_t payload[TUNNEL_CONSOLE_STATUS_SIZE];
    size_t  length = tunnel_console_status_encode(&console_said, payload, sizeof payload);
    tunnel_node_send_message(TUNNEL_TYPE_CONSOLE_STATUS, payload, length);
}

static void console_log_status(void)
{
    char text[96];
    if (!console_said.attached) {
        snprintf(text, sizeof text, console_on ? "console: nothing on the USB port" : "console: not connected");
    } else {
        snprintf(
            text, sizeof text,
            "console: %s%s (first %lu ms after start), controllers asked for 0x%x",
            console_on ? "on the USB port" : "connected over Bluetooth",
            console_said.asleep ? ", asleep" : "", (unsigned long)console_usb_up_ms,
            console_said.asked);
    }
    tunnel_node_log(TUNNEL_LOG_INFO, text);
}

static void console_note_changes(uint32_t now_ms)
{
    tunnel_console_status_t now = console_status();
    if (now.attached != console_said.attached || now.asleep != console_said.asleep ||
        now.asked != console_said.asked) {
        if (now.attached && console_usb_up_ms == 0) {
            console_usb_up_ms = now_ms;
        }
        console_said = now;
        console_send_status();
        console_log_status();
    }
    if (console_malformed) {
        console_malformed = false;
        tunnel_node_log(TUNNEL_LOG_WARNING, "console: a malformed CONSOLE_INPUT; dropped");
    }
    bool lost = console_slots_lost(&console_slots, now_ms);
    if (lost != console_was_lost) {
        console_was_lost = lost;
        // While the link is down this goes nowhere; the link says why itself.
        tunnel_node_log(TUNNEL_LOG_WARNING,
                        lost ? "console: no word from the server for 0.5 s; let go of everything"
                             : "console: the server is back");
    }
}

static void console_send_ack(uint32_t now_ms)
{
    if (console_slots.number == console_acked && console_shown == console_acked_shown) {
        return;
    }
    if (now_ms - console_acked_ms <
        (console_ack_soon ? CONSOLE_ACK_SOON_MS : CONSOLE_ACK_REST_MS)) {
        return;
    }
    uint8_t payload[TUNNEL_CONSOLE_ACK_SIZE];
    le_wr32(payload, console_slots.number);
    le_wr32(&payload[4], console_shown);
    le_wr32(&payload[8], console_shown_us);
    console_acked       = console_slots.number;
    console_acked_shown = console_shown;
    console_acked_ms    = now_ms;
    console_ack_soon    = false;
    tunnel_node_send_message(TUNNEL_TYPE_CONSOLE_INPUT_ACK, payload, sizeof payload);
}

static void console_send_output(uint32_t now_ms)
{
    if (now_ms - console_output_ms < CONSOLE_OUTPUT_GAP_MS) {
        return;
    }
    uint8_t payload[CONSOLE_OUTPUT_SIZE] = {TUNNEL_CONSOLE_OUTPUT_SLOT};
    bool    rumbles                      = false;
    for (uint8_t i = 0; i < CONSOLE_SLOTS; i++) {
        uint8_t *slot         = &payload[1 + i * TUNNEL_CONSOLE_OUTPUT_SLOT];
        slot[PRO_RUMBLE_SIZE] = console_side->lights(i);
        rumbles = console_side->rumble(i, slot, &slot[PRO_RUMBLE_SIZE + 1]) || rumbles;
    }
    bool same = memcmp(payload, console_output, sizeof payload) == 0;
    if (same && !(rumbles && now_ms - console_output_ms >= CONSOLE_OUTPUT_REPEAT_MS)) {
        return;
    }
    memcpy(console_output, payload, sizeof payload);
    console_output_ms = now_ms;
    tunnel_node_send_message(TUNNEL_TYPE_CONSOLE_OUTPUT, payload, sizeof payload);
}

// =============================================================================
// Public API
// =============================================================================

static bool console_usb_attached(void)
{
    return tud_mounted();
}

static bool console_usb_asleep(void)
{
    return tud_suspended();
}

static const console_side_t CONSOLE_USB_SIDE = {
    .attached = &console_usb_attached,
    .asleep   = &console_usb_asleep,
    .asked    = &console_usb_in_use,
    .lights   = &console_usb_lights,
    .rumble   = &console_usb_rumble,
};

bool console_node_init(void)
{
    storage_open_early();
    console_on = node_settings_usb_port() == TUNNEL_USB_PORT_CONSOLE;
    if (console_on) {
        static const console_usb_events_t EVENTS = {
            .on_load = &console_node_load,
            .on_sent = &console_node_sent,
            .on_mouse = &console_on_mouse,
        };
        console_slots_init(&console_slots);
        const console_kinds_t kinds = node_settings_console_kinds();
        console_usb_init(&kinds, &EVENTS);
        console_side = &CONSOLE_USB_SIDE;
    }
    return console_on;
}

void console_node_use(const console_side_t *side)
{
    console_slots_init(&console_slots);
    console_side = side;
}

bool console_node_on(void)
{
    return console_on;
}

bool console_node_in_use(void)
{
    return console_side != NULL && console_side->attached() && !console_side->asleep();
}

bool console_node_played(void)
{
    return console_side != NULL && console_slots_used(&console_slots);
}

void console_node_task(void)
{
    if (console_on) {
        console_usb_task();
    }
    if (!console_node_in_use()) {
        console_slots_let_pass(&console_slots); // not to be pressed when it wakes
    }
    uint32_t now_ms = console_now_ms();
    console_note_changes(now_ms);
    console_send_ack(now_ms);
    console_send_output(now_ms);
}

bool console_node_on_input(const uint8_t *payload, size_t length)
{
    if (console_side == NULL) {
        return false;
    }
    if (!console_slots_take(&console_slots, payload, length, console_now_ms())) {
        console_malformed = true; // logged by the task: nothing may be sent from here
        return false;
    }
    // Repeated ones too: the service hasn't had the last confirmation.
    console_ack_soon = console_ack_soon || console_slots_has_changes(payload, length);
    if (console_ack_soon) {
        console_acked = 0;
    }
    return true;
}

void console_node_on_sync(void)
{
    if (console_side == NULL) {
        return;
    }
    console_slots_init(&console_slots);
    memset(console_sent, 0, sizeof console_sent);
    memset(console_loaded, 0, sizeof console_loaded);
    console_shown       = 0;
    console_acked       = 0;
    console_acked_shown = 0;
    console_ack_soon    = false;
    console_was_lost    = false;
    memset(console_output, 0, sizeof console_output); // said again, whatever it is
    console_send_status();
    console_log_status();
}

void console_node_switch(void)
{
    bool to_console = node_settings_usb_port() == TUNNEL_USB_PORT_COMPUTER;
    if (to_console && !(net_link_configured() && wifi_sta_link_up())) {
        tunnel_node_log(TUNNEL_LOG_WARNING, "the button was held; the USB port stays a computer's: "
                                            "a console's node needs Wi-Fi, and it isn't connected");
        return;
    }
    node_settings_set_usb_port(to_console ? TUNNEL_USB_PORT_CONSOLE : TUNNEL_USB_PORT_COMPUTER);
    console_confirming = true;
    console_confirm_ms = console_now_ms();
    console_confirm    = to_console ? LIGHT_SHOW_TO_CONSOLE : LIGHT_SHOW_TO_COMPUTER;
    tunnel_node_log(TUNNEL_LOG_INFO,
                    to_console
                        ? "the button was held; the USB port is a console's from the next start"
                        : "the button was held; the USB port is a computer's again");
    tunnel_node_tell_settings();
    if (console_side != NULL) {
        tunnel_node_restart_in(LIGHT_CONFIRM_MS);
    }
}

bool console_node_confirming(light_show_t *show, uint32_t *since_ms)
{
    if (!console_confirming) {
        return false;
    }
    *show              = console_confirm;
    *since_ms          = console_now_ms() - console_confirm_ms;
    console_confirming = *since_ms < LIGHT_CONFIRM_MS;
    return console_confirming;
}
