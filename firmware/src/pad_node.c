/*
 * A node as a Bluetooth controller. See pad_node.h.
 *
 * BTstack's own HID device isn't used: it holds every report against the descriptor, and wants the
 * answer to GET_REPORT at once, while a device passed on answers from another node.
 *
 * Everything runs on the BTstack run loop.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pad_node.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "classic/btstack_link_key_db_tlv.h"
#include "console_node.h"
#include "identity.h"
#include "le.h"
#include "node_settings.h"
#include "pad_hid.h"
#include "pro_pad.h"
#include "radio.h"
#include "storage.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

// "Roam Pad ReCeiver": flash TLV tag of pad_store_t.
#define PAD_STORE_TAG (((uint32_t)'R' << 24) | ((uint32_t)'P' << 16) | ((uint32_t)'R' << 8) | 'C')

enum {
    PAD_STORE_VERSION = 1,

    PAD_TICK_MS    = 5,
    PAD_PLAY_MS    = 10,   // between two reports that say the same
    PAD_JOINING_MS = 66,   // until the console has given it a player number
    PAD_HELLO_MS   = 1000, // unasked, until the console says something

    PAD_SILENCE_MS  = 1000,  // without a word from the service (it pings) everything is let go of
    PAD_ANSWER_MS   = 1500,  // for a device's answer
    PAD_CALL_MS     = 10000, // how long a press keeps calling the receiver
    PAD_CALL_GAP_MS = 500,
    PAD_BUTTON_S    = 120,

    PAD_MTU         = 672, // BTstack's buffer takes 1691
    PAD_RECORD_SIZE = 400 + PAD_MAX_DESCRIPTOR,

    PAD_CLASS_GAMEPAD = 0x002508,
    PAD_SUBCLASS      = 0x08, // gamepad
    PAD_SUPERVISION   = 0x0C80,
    PAD_SSR_LATENCY   = 0x0640,
    PAD_SSR_TIMEOUT   = 0x0320,

    PAD_VENDOR_NINTENDO = 0x057E,
    PAD_PRODUCT_PRO     = 0x2009,
    PAD_VERSION_PRO     = 0x0001,

    PAD_WIRELESS_REPORT = 49, // a Pro Controller's over Bluetooth, its ID included
    PAD_LOCAL_BIT       = 0x02,

    PAD_HALF_MS = 5000, // with one of the two channels open
};

static const uint8_t PAD_GRIP[3] = {0x32, 0x32, 0x32};

// A Pro Controller's over Bluetooth, as joycontrol has it
// (github.com/mart1nro/joycontrol, profile/sdp_record_hid.xml).
static const uint8_t PAD_PRO_DESCRIPTOR[] = {
    0x05, 0x01, 0x15, 0x00, 0x09, 0x04, 0xA1, 0x01, 0x85, 0x30, 0x05, 0x01, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x0A, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0A, 0x55, 0x00, 0x65, 0x00, 0x81, 0x02,
    0x05, 0x09, 0x19, 0x0B, 0x29, 0x0E, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x04, 0x81, 0x02,
    0x75, 0x01, 0x95, 0x02, 0x81, 0x03, 0x0B, 0x01, 0x00, 0x01, 0x00, 0xA1, 0x00, 0x0B, 0x30, 0x00,
    0x01, 0x00, 0x0B, 0x31, 0x00, 0x01, 0x00, 0x0B, 0x32, 0x00, 0x01, 0x00, 0x0B, 0x35, 0x00, 0x01,
    0x00, 0x15, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x04, 0x81, 0x02, 0xC0, 0x0B,
    0x39, 0x00, 0x01, 0x00, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3B, 0x01, 0x65, 0x14, 0x75,
    0x04, 0x95, 0x01, 0x81, 0x02, 0x05, 0x09, 0x19, 0x0F, 0x29, 0x12, 0x15, 0x00, 0x25, 0x01, 0x75,
    0x01, 0x95, 0x04, 0x81, 0x02, 0x75, 0x08, 0x95, 0x34, 0x81, 0x03, 0x06, 0x00, 0xFF, 0x85, 0x21,
    0x09, 0x01, 0x75, 0x08, 0x95, 0x3F, 0x81, 0x03, 0x85, 0x81, 0x09, 0x02, 0x75, 0x08, 0x95, 0x3F,
    0x81, 0x03, 0x85, 0x01, 0x09, 0x03, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, 0x85, 0x10, 0x09, 0x04,
    0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, 0x85, 0x80, 0x09, 0x05, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83,
    0x85, 0x82, 0x09, 0x06, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x83, 0xC0,
};

// Kept in flash: only bytes, so there is no padding.
typedef struct {
    uint8_t version;
    uint8_t paired;
    uint8_t receiver[BD_ADDR_LEN];
    uint8_t key[LINK_KEY_LEN];
    uint8_t key_type;
    uint8_t mark[4]; // of the identity it was paired as
} pad_store_t;

// =============================================================================
// State
// =============================================================================

static bool pad_on;
static bool pad_read_setting;
static bool pad_known;
static bool pad_radio;

static pad_store_t    pad_store;
static pad_identity_t pad_is;
static pad_identity_t pad_next_identity; // too large for the stack
static uint8_t        pad_record[PAD_RECORD_SIZE];
static uint8_t        pad_device_id[100];

static bool     pad_pairs;
static uint32_t pad_pairs_until;

static struct {
    uint16_t control;
    uint16_t interrupt;
    bool     control_open;
    bool     interrupt_open;
    bool     incoming;
    bool     heard;   // the receiver said something
    bool     sending; // a place for a report is asked for
    uint32_t whole_ms; // when neither or both channels were last open
    uint8_t  address[BD_ADDR_LEN];
    uint8_t  key[LINK_KEY_LEN]; // made while pairing, kept once the channels are open
    uint8_t  key_type;
    bool     has_key;
    uint32_t sent_ms;
} pad_link;

static uint32_t pad_call_until; // 0: nobody asks for the receiver
static uint32_t pad_called_ms;

static pad_queue_t pad_queue;
static uint32_t    pad_spoke_ms; // the service, in as-it-is mode
static bool        pad_held;     // something was sent since everything was let go of

static pro_pad_t pad_pro;
static uint8_t   pad_lights;
static uint32_t  pad_felt_ms; // when the console last sent a report, which has its rumble

static uint8_t  pad_shake_due;
static bool     pad_shake_waits;
static bool     pad_protocol_waits;
static bool     pad_asking; // the device was asked for a report
static uint8_t  pad_asked_type;
static uint32_t pad_asked_ms;
static uint16_t pad_answer_length;
static uint8_t  pad_answer[1 + PAD_MAX_REPORT];

static uint8_t pad_told = 0xFF;

static btstack_timer_source_t                 pad_timer;
static btstack_packet_callback_registration_t pad_events;
static btstack_link_key_db_t                  pad_keys; // BTstack's, but for the receiver
static const btstack_link_key_db_t           *pad_other_keys;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t pad_now(void)
{
    return btstack_run_loop_get_time_ms();
}

static bool pad_converts(void)
{
    return pad_is.kind == PAD_KIND_CONVERTED;
}

static bool pad_connected(void)
{
    return pad_link.control_open && pad_link.interrupt_open;
}

static bool pad_is_receiver(const uint8_t address[BD_ADDR_LEN])
{
    return pad_store.paired != 0 && memcmp(pad_store.receiver, address, BD_ADDR_LEN) == 0;
}

static void pad_save(void)
{
    pad_store.version = PAD_STORE_VERSION;
    if (!storage_set(PAD_STORE_TAG, &pad_store, sizeof pad_store)) {
        printf("[pad] can't store the receiver\n");
    }
}

static uint8_t pad_state(void)
{
    if (pad_connected()) {
        return TUNNEL_PAD_STATE_CONNECTED;
    }
    if (pad_pairs) {
        return TUNNEL_PAD_STATE_PAIRING;
    }
    return pad_store.paired != 0 ? TUNNEL_PAD_STATE_AWAY : TUNNEL_PAD_STATE_NONE;
}

static void pad_tell(void)
{
    uint8_t now = pad_known ? pad_state() : TUNNEL_PAD_STATE_UNKNOWN;
    if (now != pad_told) {
        pad_told = now;
        tunnel_node_send_message(TUNNEL_TYPE_PAD_STATUS, &now, 1);
    }
}

static void pad_hang_up(void)
{
    if (pad_link.interrupt != 0) {
        l2cap_disconnect(pad_link.interrupt);
    }
    if (pad_link.control != 0) {
        l2cap_disconnect(pad_link.control);
    }
}

static void pad_link_over(void)
{
    memset(&pad_link, 0, sizeof pad_link);
    pad_queue_reset(&pad_queue);
    pro_pad_reset(&pad_pro);
    pad_shake_waits    = false;
    pad_protocol_waits = false;
    pad_asking         = false;
    pad_answer_length  = 0;
    pad_held           = false;
}

static void pad_forget(void)
{
    memset(&pad_store, 0, sizeof pad_store);
    pad_save();
    pad_call_until = 0;
    pad_hang_up();
}

static void pad_open_door(void)
{
    // Seen by all only while it pairs; otherwise only its receiver may call.
    gap_discoverable_control(pad_pairs);
    gap_connectable_control(pad_pairs || pad_store.paired != 0);
    gap_set_bondable_mode(pad_pairs);
}

static void pad_pair_for(uint32_t seconds)
{
    pad_forget();
    pad_pairs       = true;
    pad_pairs_until = pad_now() + seconds * 1000u;
    pad_open_door();
    printf("[pad] pairing for %lu s\n", (unsigned long)seconds);
}

static void pad_pair_over(void)
{
    if (pad_pairs) {
        pad_pairs = false;
        pad_open_door();
    }
}

// =============================================================================
// The receiver's key: on this node only, never among those nodes share
// =============================================================================

static int pad_get_key(bd_addr_t address, link_key_t key, link_key_type_t *type)
{
    if (!pad_is_receiver(address)) {
        return pad_other_keys->get_link_key(address, key, type);
    }
    memcpy(key, pad_store.key, LINK_KEY_LEN);
    *type = (link_key_type_t)pad_store.key_type;
    return 1;
}

static void pad_put_key(bd_addr_t address, link_key_t key, link_key_type_t type)
{
    hci_connection_t *link = hci_connection_for_bd_addr_and_type(address, BD_ADDR_TYPE_ACL);
    if (link == NULL) {
        pad_other_keys->put_link_key(address, key, type); // from another node, by the service
        return;
    }
    if (pad_pairs) {
        memcpy(pad_link.address, address, BD_ADDR_LEN);
        memcpy(pad_link.key, key, LINK_KEY_LEN);
        pad_link.key_type = (uint8_t)type;
        pad_link.has_key  = true;
    } else if (pad_is_receiver(address)) {
        memcpy(pad_store.key, key, LINK_KEY_LEN);
        pad_store.key_type = (uint8_t)type;
        pad_save();
    }
}

static void pad_delete_key(bd_addr_t address)
{
    if (!pad_is_receiver(address)) {
        pad_other_keys->delete_link_key(address);
    }
    // The receiver's stays: one that lost ours has to be paired again anyway.
}

static void pad_take_keys(void)
{
    const btstack_tlv_t *tlv;
    void                *context;
    btstack_tlv_get_instance(&tlv, &context);
    pad_other_keys           = btstack_link_key_db_tlv_get_instance(tlv, context);
    pad_keys                 = *pad_other_keys;
    pad_keys.get_link_key    = &pad_get_key;
    pad_keys.put_link_key    = &pad_put_key;
    pad_keys.delete_link_key = &pad_delete_key;
    hci_set_link_key_db(&pad_keys);
}

// =============================================================================
// What the node is
// =============================================================================

static void pad_describe(void)
{
    static uint32_t  record_handle;
    static uint32_t  id_handle;
    bool             pro = pad_converts();
    hid_sdp_record_t hid = {
        .hid_device_subclass      = (uint16_t)(pro ? PAD_SUBCLASS : pad_is.device_class & 0xFC),
        .hid_country_code         = 0,
        .hid_virtual_cable        = 1,
        .hid_remote_wake          = 1,
        .hid_reconnect_initiate   = 1,
        .hid_normally_connectable = false,
        .hid_boot_device          = false,
        .hid_ssr_host_max_latency = PAD_SSR_LATENCY,
        .hid_ssr_host_min_timeout = PAD_SSR_TIMEOUT,
        .hid_supervision_timeout  = PAD_SUPERVISION,
        .hid_descriptor           = pro ? PAD_PRO_DESCRIPTOR : pad_is.descriptor,
        .hid_descriptor_size = pro ? (uint16_t)sizeof PAD_PRO_DESCRIPTOR : pad_is.descriptor_length,
        .device_name         = pro ? "Wireless Gamepad" : pad_is.name,
    };
    if (record_handle != 0) {
        sdp_unregister_service(record_handle);
        sdp_unregister_service(id_handle);
    }
    memset(pad_record, 0, sizeof pad_record);
    record_handle = sdp_create_service_record_handle();
    hid_create_sdp_record(pad_record, record_handle, &hid);
    btstack_assert(de_get_len(pad_record) <= sizeof pad_record);
    sdp_register_service(pad_record);

    memset(pad_device_id, 0, sizeof pad_device_id);
    id_handle = sdp_create_service_record_handle();
    if (pro) {
        device_id_create_sdp_record(pad_device_id, id_handle, DEVICE_ID_VENDOR_ID_SOURCE_USB,
                                    PAD_VENDOR_NINTENDO, PAD_PRODUCT_PRO, PAD_VERSION_PRO);
    } else {
        device_id_create_sdp_record(pad_device_id, id_handle, pad_is.id_source, pad_is.vendor_id,
                                    pad_is.product_id, pad_is.version);
    }
    btstack_assert(de_get_len(pad_device_id) <= sizeof pad_device_id);
    sdp_register_service(pad_device_id);

    gap_set_class_of_device(pro ? PAD_CLASS_GAMEPAD : pad_is.device_class);
    gap_set_local_name(pro ? "Pro Controller" : pad_is.name);
}

static uint8_t pad_on_identity(const tunnel_frame_t *frame)
{
    if (!pad_identity_read(frame->payload, frame->length, &pad_next_identity)) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    if (pad_known && pad_identity_same(&pad_is, &pad_next_identity)) {
        pad_is = pad_next_identity; // what is neutral may differ
        return 0;
    }
    pad_is        = pad_next_identity;
    pad_known     = true;
    uint32_t mark = pad_identity_mark(&pad_is);
    if (pad_store.paired != 0 && le_rd32(pad_store.mark) != mark) {
        // It knows this node as something else, and would go on as if it still were that.
        printf("[pad] it's another device now: the receiver is forgotten\n");
        pad_forget();
    }
    pad_describe();
    radio_restart();
    pad_tell();
    return 0;
}

// =============================================================================
// Sending
// =============================================================================

static void pad_want_to_send(uint16_t channel)
{
    if (channel != 0) {
        l2cap_request_can_send_now_event(channel);
    }
}

// Whether the next report is due. Converted, that's all the time.
static bool pad_report_due(uint32_t now)
{
    if (!pad_converts()) {
        return pad_queue_next(&pad_queue) != NULL;
    }
    if (pad_pro.reply_count > 0) {
        return true;
    }
    uint32_t gap = pad_lights != 0 || pad_pro.lights != 0 ? PAD_PLAY_MS : PAD_JOINING_MS;
    if (!pad_link.heard) {
        gap = PAD_HELLO_MS;
    }
    return now - pad_link.sent_ms >= gap;
}

static void pad_send_report(void)
{
    uint32_t now = pad_now();
    if (!pad_converts()) {
        const pad_report_t *report = pad_queue_next(&pad_queue);
        if (report != NULL) {
            static uint8_t message[1 + PAD_MAX_REPORT];
            message[0] = PAD_HID_INPUT;
            memcpy(&message[1], report->data, report->length);
            (void)l2cap_send(pad_link.interrupt, message, (uint16_t)(report->length + 1));
            pad_queue_sent(&pad_queue);
        }
        pad_link.sent_ms = now;
        return;
    }
    uint8_t message[1 + PRO_PAD_REPORT_SIZE];
    message[0]   = PAD_HID_INPUT;
    bool playing = pad_pro.reply_count == 0;
    if (playing) {
        (void)console_node_load(0, &pad_pro.state);
    }
    // Before it's asked too: a console waits for the first report.
    bool streaming    = pad_pro.streaming;
    pad_pro.streaming = true;
    bool any          = pro_pad_next_report(&pad_pro, now, &message[1]);
    pad_pro.streaming = pad_pro.streaming && streaming;
    if (any &&
        l2cap_send(pad_link.interrupt, message, 1 + PAD_WIRELESS_REPORT) == ERROR_CODE_SUCCESS &&
        playing) {
        console_node_sent(0);
    }
    pad_link.sent_ms = now;
}

static void pad_send_control(void)
{
    if (pad_shake_waits) {
        pad_shake_waits = false;
        (void)l2cap_send(pad_link.control, &pad_shake_due, 1);
    } else if (pad_protocol_waits) {
        pad_protocol_waits           = false;
        static const uint8_t MODE[2] = {0xA0, 0x01};
        (void)l2cap_send(pad_link.control, MODE, sizeof MODE);
    } else if (pad_answer_length > 0) {
        (void)l2cap_send(pad_link.control, pad_answer, pad_answer_length);
        pad_answer_length = 0;
    }
    if (pad_shake_waits || pad_protocol_waits || pad_answer_length > 0) {
        pad_want_to_send(pad_link.control);
    }
}

static void pad_shake(uint8_t result)
{
    pad_shake_due   = result;
    pad_shake_waits = true;
    pad_want_to_send(pad_link.control);
}

// =============================================================================
// What the receiver says
// =============================================================================

static void pad_on_said(const pad_says_t *says)
{
    switch (says->what) {
    case PAD_SAYS_SHAKE:
        pad_shake(says->shake);
        break;
    case PAD_SAYS_PROTOCOL:
        pad_protocol_waits = true;
        pad_want_to_send(pad_link.control);
        break;
    case PAD_SAYS_REPORT:
        if (pad_converts()) {
            pro_pad_on_output(&pad_pro, says->report, says->length);
            pad_lights  = pad_pro.lights;
            pad_felt_ms = pad_now();
        } else if (says->length <= PAD_MAX_REPORT) {
            static uint8_t payload[1 + PAD_MAX_REPORT];
            payload[0] = says->type;
            memcpy(&payload[1], says->report, says->length);
            tunnel_node_send_message(TUNNEL_TYPE_PAD_REPORT, payload, says->length + 1);
        }
        if (says->shakes) {
            pad_shake(says->shake);
        }
        break;
    case PAD_SAYS_ASK:
        if (pad_converts() || pad_asking) {
            pad_shake(pad_converts() ? PAD_SHAKE_UNSUPPORTED : PAD_SHAKE_NOT_READY);
        } else {
            uint8_t payload[2] = {says->type, says->id};
            pad_asking         = true;
            pad_asked_type     = says->type;
            pad_asked_ms       = pad_now();
            tunnel_node_send_message(TUNNEL_TYPE_PAD_ASK, payload, sizeof payload);
        }
        break;
    case PAD_SAYS_UNPLUG:
        printf("[pad] the receiver forgot this node\n");
        pad_forget();
        pad_open_door();
        break;
    default:
        break;
    }
}

static void pad_on_open(void)
{
    if (!pad_connected()) {
        return;
    }
    if (pad_pairs && pad_link.has_key) {
        memcpy(pad_store.receiver, pad_link.address, BD_ADDR_LEN);
        memcpy(pad_store.key, pad_link.key, LINK_KEY_LEN);
        pad_store.key_type = pad_link.key_type;
        pad_store.paired   = 1;
        le_wr32(pad_store.mark, pad_identity_mark(&pad_is));
        pad_save();
        pad_pair_over();
        printf("[pad] paired\n");
    }
    memset(pad_link.key, 0, sizeof pad_link.key);
    pad_call_until   = 0;
    pad_lights       = 0;
    pad_link.sent_ms = pad_now() - PAD_HELLO_MS; // the first at once
    printf("[pad] connected\n");
}

static void pad_on_channel(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    if (packet_type == L2CAP_DATA_PACKET) {
        bool interrupt = channel == pad_link.interrupt;
        if (interrupt || channel == pad_link.control) {
            pad_link.heard  = true;
            pad_says_t says = pad_hid_hear(packet, size, interrupt);
            pad_on_said(&says);
        }
        return;
    }
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case L2CAP_EVENT_INCOMING_CONNECTION: {
        uint16_t  cid = l2cap_event_incoming_connection_get_local_cid(packet);
        uint16_t  psm = l2cap_event_incoming_connection_get_psm(packet);
        uint16_t *own = psm == PSM_HID_CONTROL ? &pad_link.control : &pad_link.interrupt;
        if (*own != 0) {
            l2cap_decline_connection(cid);
            break;
        }
        *own              = cid;
        pad_link.incoming = true;
        l2cap_accept_connection(cid);
        break;
    }
    case L2CAP_EVENT_CHANNEL_OPENED: {
        uint16_t cid    = l2cap_event_channel_opened_get_local_cid(packet);
        uint8_t  status = l2cap_event_channel_opened_get_status(packet);
        uint16_t psm    = l2cap_event_channel_opened_get_psm(packet);
        if (cid != pad_link.control && cid != pad_link.interrupt) {
            break;
        }
        if (status != ERROR_CODE_SUCCESS) {
            printf("[pad] no channel (status 0x%02x)\n", status);
            *(cid == pad_link.control ? &pad_link.control : &pad_link.interrupt) = 0;
            if (pad_link.control == 0 && pad_link.interrupt == 0) {
                pad_link_over();
            } else {
                pad_hang_up();
            }
            break;
        }
        if (psm == PSM_HID_CONTROL) {
            pad_link.control_open = true;
            if (!pad_link.incoming) {
                bd_addr_t receiver;
                memcpy(receiver, pad_store.receiver, BD_ADDR_LEN);
                if (l2cap_create_channel(&pad_on_channel, receiver, PSM_HID_INTERRUPT, PAD_MTU,
                                         &pad_link.interrupt) != ERROR_CODE_SUCCESS) {
                    pad_link.interrupt = 0;
                    pad_hang_up();
                }
            }
        } else {
            pad_link.interrupt_open = true;
        }
        pad_on_open();
        break;
    }
    case L2CAP_EVENT_CHANNEL_CLOSED: {
        uint16_t cid = l2cap_event_channel_closed_get_local_cid(packet);
        if (cid == pad_link.control) {
            pad_link.control      = 0;
            pad_link.control_open = false;
        } else if (cid == pad_link.interrupt) {
            pad_link.interrupt      = 0;
            pad_link.interrupt_open = false;
            pad_link.sending        = false; // its turn to send never comes
        } else {
            break;
        }
        if (pad_link.control == 0 && pad_link.interrupt == 0) {
            printf("[pad] disconnected\n");
            pad_link_over();
        }
        break;
    }
    case L2CAP_EVENT_CAN_SEND_NOW:
        if (l2cap_event_can_send_now_get_local_cid(packet) == pad_link.control) {
            pad_send_control();
        } else if (pad_link.interrupt_open) {
            pad_link.sending = false;
            pad_send_report();
        }
        break;
    default:
        break;
    }
    pad_tell();
}

static int pad_accept(bd_addr_t address, hci_link_type_t link_type)
{
    return link_type == HCI_LINK_TYPE_ACL && (pad_pairs || pad_is_receiver(address));
}

static void pad_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel, (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    bd_addr_t address;
    switch (hci_event_packet_get_type(packet)) {
    case BTSTACK_EVENT_STATE:
        pad_radio = btstack_event_state_get_state(packet) == HCI_STATE_WORKING;
        if (pad_radio) {
            pad_open_door();
        } else if (btstack_event_state_get_state(packet) == HCI_STATE_OFF) {
            pad_link_over();
        }
        pad_tell();
        break;
    case HCI_EVENT_PIN_CODE_REQUEST:
        hci_event_pin_code_request_get_bd_addr(packet, address);
        gap_pin_code_response(address, "0000"); // receivers from before secure simple pairing
        break;
    default:
        break;
    }
}

// =============================================================================
// From time to time
// =============================================================================

static void pad_call_receiver(uint32_t now)
{
    if (pad_call_until == 0 || pad_store.paired == 0 || pad_pairs || pad_link.control != 0 ||
        pad_link.interrupt != 0 || now - pad_called_ms < PAD_CALL_GAP_MS) {
        return;
    }
    if ((int32_t)(now - pad_call_until) >= 0) {
        pad_call_until = 0;
        return;
    }
    pad_called_ms = now;
    bd_addr_t receiver;
    memcpy(receiver, pad_store.receiver, BD_ADDR_LEN);
    memcpy(pad_link.address, pad_store.receiver, BD_ADDR_LEN);
    if (l2cap_create_channel(&pad_on_channel, receiver, PSM_HID_CONTROL, PAD_MTU,
                             &pad_link.control) != ERROR_CODE_SUCCESS) {
        pad_link.control = 0;
    }
}

static void pad_on_tick(btstack_timer_source_t *timer)
{
    uint32_t now = pad_now();
    if (pad_pairs && (int32_t)(now - pad_pairs_until) >= 0) {
        pad_pair_over();
    }
    if (pad_radio) {
        pad_call_receiver(now);
    }
    if (pad_link.control_open == pad_link.interrupt_open) {
        pad_link.whole_ms = now;
    } else if (now - pad_link.whole_ms > PAD_HALF_MS) {
        pad_link.whole_ms = now;
        pad_hang_up(); // nothing can be played on it, and no other could call
    }
    if (!pad_converts() && pad_held && now - pad_spoke_ms > PAD_SILENCE_MS) {
        pad_held = false;
        if (pad_is.neutral_length > 0) {
            (void)pad_queue_put(&pad_queue, pad_is.neutral, pad_is.neutral_length);
        }
    }
    if (pad_asking && now - pad_asked_ms > PAD_ANSWER_MS) {
        pad_asking = false;
        pad_shake(PAD_SHAKE_NOT_READY);
    }
    if (pad_connected() && !pad_link.sending && pad_report_due(now)) {
        pad_link.sending = true;
        pad_want_to_send(pad_link.interrupt);
    }
    if (pad_known && pad_converts()) {
        console_node_task();
    }
    pad_tell();
    btstack_run_loop_set_timer(timer, PAD_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// For console_node.c: this end in place of the USB port
// =============================================================================

static bool pad_side_attached(void)
{
    return pad_connected();
}

static bool pad_side_asleep(void)
{
    return false;
}

static bool pad_side_asked(uint8_t pad)
{
    return pad == 0 && pad_connected() && pad_pro.streaming;
}

static uint8_t pad_side_lights(uint8_t pad)
{
    return pad == 0 ? pad_lights : 0;
}

static bool pad_side_rumble(uint8_t pad, uint8_t rumble[PRO_RUMBLE_SIZE], uint8_t motors[2])
{
    static pro_rumble_t still;
    motors[0] = motors[1] = 0;
    if (pad == 0 && pad_now() - pad_felt_ms <= PAD_SILENCE_MS) {
        return pro_rumble_read(&pad_pro.rumble, rumble);
    }
    // The console says nothing: it's over.
    if (pad == 0) {
        pro_rumble_init(&pad_pro.rumble);
    }
    pro_rumble_init(&still);
    return pro_rumble_read(&still, rumble);
}

static const console_side_t PAD_SIDE = {
    .attached = &pad_side_attached,
    .asleep   = &pad_side_asleep,
    .asked    = &pad_side_asked,
    .lights   = &pad_side_lights,
    .rumble   = &pad_side_rumble,
};

// =============================================================================
// Public API
// =============================================================================

bool pad_node_on(void)
{
    if (!pad_read_setting && storage_ready()) {
        pad_read_setting = true;
        pad_on           = node_settings_usb_port() == TUNNEL_USB_PORT_BLUETOOTH;
    }
    return pad_on;
}

bool pad_node_known(void)
{
    return pad_known;
}

void pad_node_address(uint8_t out[6])
{
    identity_factory_address(out);
    out[0] |= PAD_LOCAL_BIT; // the radio's own may be the one all nodes share
}

void pad_node_init(void)
{
    uint8_t own[BD_ADDR_LEN];
    pad_node_address(own);
    pro_pad_init(&pad_pro, own, PAD_GRIP);
    pad_pro.wireless = true;
    console_node_use(&PAD_SIDE);

    if (storage_get(PAD_STORE_TAG, &pad_store, sizeof pad_store) != (int)sizeof pad_store ||
        pad_store.version != PAD_STORE_VERSION) {
        memset(&pad_store, 0, sizeof pad_store);
    }
    pad_take_keys();
    sdp_init();
    gap_set_security_level(LEVEL_2);
    gap_set_required_encryption_key_size(7); // as hid_classic.c: older receivers can't do more
    gap_ssp_set_io_capability(SSP_IO_CAPABILITY_NO_INPUT_NO_OUTPUT);
    gap_ssp_set_authentication_requirement(
        SSP_IO_AUTHREQ_MITM_PROTECTION_NOT_REQUIRED_GENERAL_BONDING);
    gap_ssp_set_auto_accept(1); // only who pad_accept() lets in
    gap_register_classic_connection_filter(&pad_accept);
    // It takes the sniff mode the receiver asks for, and never asks itself.
    gap_set_default_link_policy_settings(LM_LINK_POLICY_ENABLE_SNIFF_MODE |
                                         LM_LINK_POLICY_ENABLE_ROLE_SWITCH);
    gap_set_allow_role_switch(true);
    l2cap_register_service(&pad_on_channel, PSM_HID_CONTROL, PAD_MTU, LEVEL_2);
    l2cap_register_service(&pad_on_channel, PSM_HID_INTERRUPT, PAD_MTU, LEVEL_2);

    pad_events.callback = &pad_on_hci_event;
    hci_add_event_handler(&pad_events);
    btstack_run_loop_set_timer_handler(&pad_timer, &pad_on_tick);
    btstack_run_loop_set_timer(&pad_timer, PAD_TICK_MS);
    btstack_run_loop_add_timer(&pad_timer);
}

static uint8_t pad_on_set(const tunnel_frame_t *frame)
{
    if (frame->length < 1) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    switch (frame->payload[0]) {
    case TUNNEL_PAD_PAIR: {
        uint16_t seconds = frame->length >= 3 ? le_rd16(&frame->payload[1]) : 0;
        if (seconds < TUNNEL_TV_MIN_SECONDS || seconds > TUNNEL_TV_MAX_SECONDS) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pad_pair_for(seconds);
        break;
    }
    case TUNNEL_PAD_STOP:
        pad_pair_over();
        break;
    case TUNNEL_PAD_FORGET:
        pad_pair_over();
        pad_forget();
        pad_open_door();
        break;
    case TUNNEL_PAD_CALL:
        pad_call_until = (pad_now() + PAD_CALL_MS) | 1u; // never 0
        break;
    case TUNNEL_PAD_LEAVE:
        pad_call_until = 0;
        if (!pad_pairs) {
            pad_hang_up();
        }
        break;
    default:
        return TUNNEL_ERROR_TOO_SHORT;
    }
    pad_tell();
    return 0;
}

static uint8_t pad_on_report(const tunnel_frame_t *frame)
{
    if (frame->length < 1 || frame->length > 1 + PAD_MAX_REPORT) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    uint8_t        type   = frame->payload[0];
    const uint8_t *report = &frame->payload[1];
    size_t         length = frame->length - 1u;
    if (type == PAD_REPORT_INPUT) {
        if (length > 0 && pad_connected()) {
            pad_held = true;
            (void)pad_queue_put(&pad_queue, report, length);
        }
        return 0;
    }
    if ((type & PAD_REPORT_ANSWER) == 0) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    if (pad_asking && (type & 0x03) == pad_asked_type) { // a late one is dropped
        pad_asking = false;
        if (length == 0) {
            pad_shake(PAD_SHAKE_UNSUPPORTED);
        } else {
            pad_answer[0] = (uint8_t)(0xA0 | pad_asked_type);
            memcpy(&pad_answer[1], report, length);
            pad_answer_length = (uint16_t)(length + 1);
            pad_want_to_send(pad_link.control);
        }
    }
    return 0;
}

uint8_t pad_node_on_frame(const tunnel_frame_t *frame)
{
    switch (frame->type) {
    case TUNNEL_TYPE_PAD_SET:
        return pad_on_set(frame);
    case TUNNEL_TYPE_PAD_IDENTITY:
        return pad_on_identity(frame);
    default:
        return pad_on_report(frame);
    }
}

void pad_node_heard(void)
{
    pad_spoke_ms = pad_now();
}

void pad_node_on_sync(void)
{
    pad_told = 0xFF;
    pad_tell();
}

void pad_node_button(bool pair)
{
    if (pair && pad_known) {
        pad_pair_for(PAD_BUTTON_S);
    } else if (!pair) {
        pad_pair_over();
    }
}

bool pad_node_pairing(void)
{
    return pad_pairs;
}

