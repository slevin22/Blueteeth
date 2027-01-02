/*
 * Headphones and speakers. See audio.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "audio_queue.h"
#include "audio_watch.h"
#if BLUETEETH_MIC
#include "audio_mic.h"
#endif
#include "btstack.h"
#include "hid_classic.h"
#include "pairing.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    AUDIO_MAJOR_SHIFT = 8, // class of device: the major class (Assigned Numbers 2.8)
    AUDIO_MAJOR_MASK  = 0x1F,
    AUDIO_MAJOR       = 0x04,

    AUDIO_RATE = 48000, // every sink takes it (A2DP 1.3.2, 4.3.2.1)

    // One that connects by itself mostly asks for sound within a second.
    AUDIO_ASK_MS          = 2500,
    AUDIO_CALL_MS         = 5000, // the radio does little else meanwhile
    AUDIO_STATUS_MS       = 1000,
    AUDIO_LONGEST_WAIT_US = 20000,
    // No sound for this many looks at the status: its radio rests.
    AUDIO_START_MS    = 5000, // for the headphones to answer a start
    AUDIO_QUIET_LOOKS = 3,

    AUDIO_FIRST_RETRY_MS = 5, // while the radio takes another command

    AUDIO_A2DP_RECORD_SIZE  = 150,
    AUDIO_AVRCP_RECORD_SIZE = 200,
};

// Its buttons, as bits of the one-byte input report (§25).
enum {
    AUDIO_BUTTON_PLAY_PAUSE  = 0x01,
    AUDIO_BUTTON_NEXT        = 0x02,
    AUDIO_BUTTON_PREVIOUS    = 0x04,
    AUDIO_BUTTON_STOP        = 0x08,
    AUDIO_BUTTON_VOLUME_UP   = 0x10,
    AUDIO_BUTTON_VOLUME_DOWN = 0x20,
};

// clang-format off
static const uint8_t AUDIO_DESCRIPTOR[] = {
    0x06, 0xBA, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0, // it plays sound (hid_kind.h)
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01,             // consumer control
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x06,
    0x09, 0xCD, 0x09, 0xB5, 0x09, 0xB6, 0x09, 0xB7, // play/pause, next, previous, stop
    0x09, 0xE9, 0x09, 0xEA, 0x81, 0x02,             // volume up, down
    0x95, 0x02, 0x81, 0x03, 0xC0,
};
// clang-format on

// SBC at 48 kHz, joint or plain stereo, every block length, subband count and
// allocation, bitpool 2 to 53 (A2DP 1.3.2, 4.3.2).
static const uint8_t AUDIO_SBC_CAPABILITIES[] = {
    (AVDTP_SBC_48000 << 4) | AVDTP_SBC_JOINT_STEREO | AVDTP_SBC_STEREO, 0xFF, 2, 53};

// =============================================================================
// State
// =============================================================================

typedef struct {
    bool      used; // an A2DP connection to `address`, or one starting
    bd_addr_t address;
    uint16_t  cid;
    bool      configured;
    bool      open; // the stream can start
    bool      starting;
    uint32_t  starting_ms; // since when
    bool      streaming;
    bool      asked_to_send;
    bool      wanted; // the service plays
    bool      voice;  // the microphone is open: what plays comes over its link
    uint16_t  keep_ms;
    uint8_t   quiet; // looks at the status with nothing waiting
    uint8_t   told_state;
    uint16_t  avrcp_cid;
    uint8_t   volume;

    tunnel_audio_format_t format; // `dev`, `max_payload` and `volume` not set
} audio_t;

static audio_t                audio;
static audio_queue_t          audio_queue;
static uint8_t                audio_seid;
static uint8_t                audio_sbc_configuration[sizeof AUDIO_SBC_CAPABILITIES];
static btstack_timer_source_t audio_send_timer;
static btstack_timer_source_t audio_status_timer;
static btstack_timer_source_t audio_ask_timer;
static btstack_timer_source_t audio_call_timer;
#if !BLUETEETH_PC
static btstack_timer_source_t                 audio_first_timer;
static btstack_packet_callback_registration_t audio_first_events;
static hci_con_handle_t                       audio_first_link = HCI_CON_HANDLE_INVALID;
#endif
static bd_addr_t audio_call_address;
static bd_addr_t audio_ask_address;
static bool      audio_asking;
// The last one turned away while another was here.
static bd_addr_t audio_turned_away;
static bool      audio_turned_any;

// =============================================================================
// Helpers
// =============================================================================

static bool audio_is(const bd_addr_t address)
{
    return audio.used && memcmp(audio.address, address, BD_ADDR_LEN) == 0;
}

static uint32_t audio_now_us(void)
{
    return btstack_run_loop_get_time_ms() * 1000u; // wraps as a microsecond clock would
}

static void audio_timer(btstack_timer_source_t *timer, uint32_t ms)
{
    btstack_run_loop_remove_timer(timer);
    btstack_run_loop_set_timer(timer, ms);
    btstack_run_loop_add_timer(timer);
}

// The CYW43 gives sound no right of way: looking for devices and other links
// left it a quarter of the time it needs (measured 2027-01-02, docs/audio-plan.md).
// Broadcom's own command puts one link before the rest, as Android and macOS do
// for sound. A PC's adapter can be of any make, where it may mean something else.
#if !BLUETEETH_PC
enum { AUDIO_SOUND_FIRST = HCI_OPCODE(0x3f, 0x57) };

// Connection handle; 1 before the others, 0 among them.
static const hci_cmd_t audio_sound_first = {AUDIO_SOUND_FIRST, "H1"};

// Tells the radio what goes for the link now, once it takes a command.
static void audio_on_first_timer(btstack_timer_source_t *timer)
{
    if (hci_connection_for_handle(audio_first_link) == NULL) {
        return; // it went, and its right of way with it
    }
    if (!hci_can_send_command_packet_now()) {
        audio_timer(timer, AUDIO_FIRST_RETRY_MS);
        return;
    }
    hci_send_cmd(&audio_sound_first, audio_first_link, audio.streaming ? 1 : 0);
}

static void audio_on_first_answer(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                  uint16_t size)
{
    (void)channel;
    if (packet_type == HCI_EVENT_PACKET && size >= 6 &&
        hci_event_packet_get_type(packet) == HCI_EVENT_COMMAND_COMPLETE &&
        little_endian_read_16(packet, 3) == AUDIO_SOUND_FIRST && packet[5] != ERROR_CODE_SUCCESS) {
        printf("[audio] the radio won't put sound first (status 0x%02x)\n", packet[5]);
    }
}
#endif

// The stream started or stopped.
static void audio_share_radio(void)
{
#if !BLUETEETH_PC
    const hci_connection_t *link =
        hci_connection_for_bd_addr_and_type(audio.address, BD_ADDR_TYPE_ACL);
    if (link != NULL) {
        audio_first_link = link->con_handle;
        audio_on_first_timer(&audio_first_timer);
    }
#endif
    tunnel_node_audio_changed();
}

static void audio_tell_status(void)
{
    audio.told_state             = (uint8_t)audio_queue.state;
    tunnel_audio_status_t status = {
        .state      = (uint8_t)audio_queue.state,
        .waiting_ms = audio_queue_waiting_ms(&audio_queue),
        .missing    = audio_queue.missing,
        .late       = audio_queue.late,
        .empty      = audio_queue.empty,
    };
    tunnel_node_audio_status(&status);
}

// Sends what is due, or looks again when it will be.
static void audio_send_next(void)
{
    if (!audio.streaming || audio.asked_to_send) {
        return;
    }
    uint32_t now = audio_now_us();
    if (audio_queue_due(&audio_queue, now) != NULL) {
        audio.asked_to_send = true;
        a2dp_source_stream_endpoint_request_can_send_now(audio.cid, audio_seid);
        return;
    }
    uint32_t wait = audio_queue_wait_us(&audio_queue, now, AUDIO_LONGEST_WAIT_US);
    audio_timer(&audio_send_timer, wait / 1000u + 1u);
}

static void audio_on_send_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    audio_send_next();
}

static void audio_on_can_send(void)
{
    audio.asked_to_send          = false;
    const audio_packet_t *packet = audio_queue_due(&audio_queue, audio_now_us());
    if (audio.streaming && packet != NULL) {
        // BTstack copies it before it returns.
        uint8_t status = a2dp_source_stream_send_media_payload_rtp(
            audio.cid, audio_seid, 0, audio_queue.clock, (uint8_t *)packet->data, packet->length);
        if (status != BTSTACK_ACL_BUFFERS_FULL) {
            audio_queue_sent(&audio_queue);
        }
    }
    audio_send_next();
}

// Starts the stream once there is sound for it.
static void audio_start_if_wanted(void)
{
    uint32_t now = btstack_run_loop_get_time_ms();
    if (audio.starting && now - audio.starting_ms > AUDIO_START_MS) {
        audio.starting = false; // never answered
    }
    if (audio.wanted && !audio.voice && audio.open && !audio.streaming && !audio.starting &&
        audio_queue.count > 0) {
        audio.starting    = a2dp_source_start_stream(audio.cid, audio_seid) == ERROR_CODE_SUCCESS;
        audio.starting_ms = now;
    }
}

static void audio_pause(void)
{
    if (audio.streaming) {
        a2dp_source_pause_stream(audio.cid, audio_seid);
    }
}

static void audio_on_status_timer(btstack_timer_source_t *timer)
{
    if (!audio.wanted) {
        return;
    }
    audio.quiet = audio_queue.count > 0
                      ? 0
                      : (uint8_t)(audio.quiet < UINT8_MAX ? audio.quiet + 1 : UINT8_MAX);
    if (audio.quiet == AUDIO_QUIET_LOOKS) {
        audio_pause(); // the service went, or has nothing to say
    }
    audio_start_if_wanted();
    audio_tell_status();
    audio_timer(timer, AUDIO_STATUS_MS);
}

static void audio_stop_asking(void)
{
    audio_asking = false;
    btstack_run_loop_remove_timer(&audio_ask_timer);
}

static void audio_on_ask_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    audio_asking = false;
    if (!audio.used || !audio.open) {
        uint8_t status = audio_connect(audio_ask_address);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[audio] %s: can't ask it for sound (status 0x%02x)\n",
                   bd_addr_to_str(audio_ask_address), status);
        }
    }
}

// It hasn't answered: the radio is for the others again.
static void audio_on_call_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    if (audio_is(audio_call_address) && !audio.open) {
        hid_classic_cancel_pair(audio_call_address); // only if it's still being called
    }
}

// The one in use has gone, or its stream has.
static void audio_over(void)
{
    if (!audio.used) {
        return;
    }
    bd_addr_t address;
    memcpy(address, audio.address, BD_ADDR_LEN);
    btstack_run_loop_remove_timer(&audio_send_timer);
    btstack_run_loop_remove_timer(&audio_status_timer);
    audio_queue_play(&audio_queue, false, 0);
#if BLUETEETH_MIC
    audio_mic_gone();
#endif
    memset(&audio, 0, sizeof audio);
    audio_turned_any = false;
    hid_classic_audio_down(address);
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void audio_on_configuration(const uint8_t *packet)
{
    if (a2dp_subevent_signaling_media_codec_sbc_configuration_get_a2dp_cid(packet) != audio.cid) {
        return;
    }
    tunnel_audio_format_t *format = &audio.format;
    format->codec                 = 0;
    format->rate =
        a2dp_subevent_signaling_media_codec_sbc_configuration_get_sampling_frequency(packet);
    // BTstack counts modes and allocations from 1, in this order.
    format->channels =
        (uint8_t)(a2dp_subevent_signaling_media_codec_sbc_configuration_get_channel_mode(packet) -
                  1);
    format->blocks = a2dp_subevent_signaling_media_codec_sbc_configuration_get_block_length(packet);
    format->subbands = a2dp_subevent_signaling_media_codec_sbc_configuration_get_subbands(packet);
    format->allocation =
        (uint8_t)(a2dp_subevent_signaling_media_codec_sbc_configuration_get_allocation_method(
                      packet) -
                  1);
    format->bitpool_min =
        a2dp_subevent_signaling_media_codec_sbc_configuration_get_min_bitpool_value(packet);
    format->bitpool_max =
        a2dp_subevent_signaling_media_codec_sbc_configuration_get_max_bitpool_value(packet);
    audio.configured = format->rate == AUDIO_RATE && format->blocks > 0 && format->subbands > 0;
    printf("[audio] %s: SBC %u Hz, mode %u, %u blocks, %u subbands, bitpool %u-%u\n",
           bd_addr_to_str(audio.address), (unsigned)format->rate, (unsigned)format->channels,
           (unsigned)format->blocks, (unsigned)format->subbands, (unsigned)format->bitpool_min,
           (unsigned)format->bitpool_max);
}

static void audio_on_signaling(const uint8_t *packet)
{
    bd_addr_t address;
    a2dp_subevent_signaling_connection_established_get_bd_addr(packet, address);
    uint8_t  status = a2dp_subevent_signaling_connection_established_get_status(packet);
    uint16_t cid    = a2dp_subevent_signaling_connection_established_get_a2dp_cid(packet);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[audio] %s: no sound connection (status 0x%02x)\n", bd_addr_to_str(address),
               status);
        if (audio_is(address)) {
            audio_over();
        }
        pairing_failed(address, status);
        hid_classic_audio_drop(address);
        return;
    }
    if (audio.used && !audio_is(address)) {
        printf("[audio] %s: turned away, another one is connected\n", bd_addr_to_str(address));
        tunnel_node_log(TUNNEL_LOG_WARNING,
                        "headphones turned away: this node already has others connected");
        memcpy(audio_turned_away, address, BD_ADDR_LEN);
        audio_turned_any = true;
        hid_classic_audio_drop(address);
        return;
    }
    if (!audio.used) {
        memset(&audio, 0, sizeof audio);
        audio.used   = true;
        audio.volume = TUNNEL_AUDIO_NO_VOLUME;
        memcpy(audio.address, address, BD_ADDR_LEN);
    }
    audio.cid = cid;
    pairing_secured(address);
}

static void audio_on_stream_open(const uint8_t *packet)
{
    bd_addr_t address;
    a2dp_subevent_stream_established_get_bd_addr(packet, address);
    uint8_t status = a2dp_subevent_stream_established_get_status(packet);
    if (!audio_is(address)) {
        return; // turned away, or its failure is dealt with
    }
    if (status != ERROR_CODE_SUCCESS || !audio.configured) {
        printf("[audio] %s: no stream (status 0x%02x)\n", bd_addr_to_str(address), status);
        pairing_failed(address, status != ERROR_CODE_SUCCESS
                                    ? status
                                    : ERROR_CODE_UNSUPPORTED_FEATURE_OR_PARAMETER_VALUE);
        audio_over();
        hid_classic_audio_drop(address);
        return;
    }
    audio_stop_asking();
    audio.open = true;
    int room   = a2dp_max_media_payload_size(audio.cid, audio_seid) - AUDIO_QUEUE_HEADER;
    audio.format.max_payload = (uint16_t)(room > AUDIO_QUEUE_MAX_DATA ? AUDIO_QUEUE_MAX_DATA
                                          : room < 0                  ? 0
                                                                      : room);
    audio_queue_init(&audio_queue, AUDIO_RATE,
                     (uint16_t)(audio.format.blocks * audio.format.subbands));
    printf("[audio] %s: ready, %u bytes a packet\n", bd_addr_to_str(address),
           (unsigned)audio.format.max_payload);
    uint16_t avrcp_cid;
    (void)avrcp_connect(audio.address, &avrcp_cid); // refused if it connected already
    hid_classic_audio_up(audio.address);
}

static void audio_on_a2dp_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_A2DP_META) {
        return;
    }
    switch (hci_event_a2dp_meta_get_subevent_code(packet)) {
    case A2DP_SUBEVENT_SIGNALING_CONNECTION_ESTABLISHED:
        audio_on_signaling(packet);
        break;

    case A2DP_SUBEVENT_SIGNALING_MEDIA_CODEC_SBC_CONFIGURATION:
        audio_on_configuration(packet);
        break;

    case A2DP_SUBEVENT_STREAM_ESTABLISHED:
        audio_on_stream_open(packet);
        break;

    case A2DP_SUBEVENT_STREAM_STARTED:
        audio.starting = false;
        if (a2dp_subevent_stream_started_get_a2dp_cid(packet) != audio.cid) {
            break;
        }
        audio.streaming     = true;
        audio.asked_to_send = false;
        audio.quiet         = 0;
        if (audio.avrcp_cid != 0) {
            avrcp_target_set_playback_status(audio.avrcp_cid, AVRCP_PLAYBACK_STATUS_PLAYING);
        }
        audio_share_radio();
        if (audio.wanted && !audio.voice) {
            audio_send_next();
        } else {
            audio_pause(); // stopped meanwhile
        }
        break;

    case A2DP_SUBEVENT_COMMAND_REJECTED:
        audio.starting = false; // tried again at the next look
        break;

    case A2DP_SUBEVENT_STREAM_SUSPENDED:
    case A2DP_SUBEVENT_STREAM_STOPPED:
        audio.streaming     = false;
        audio.asked_to_send = false;
        btstack_run_loop_remove_timer(&audio_send_timer);
        if (audio.avrcp_cid != 0) {
            avrcp_target_set_playback_status(audio.avrcp_cid, AVRCP_PLAYBACK_STATUS_PAUSED);
        }
        audio_share_radio();
        break;

    case A2DP_SUBEVENT_STREAMING_CAN_SEND_MEDIA_PACKET_NOW:
        audio_on_can_send();
        break;

    case A2DP_SUBEVENT_STREAM_RELEASED:
        if (a2dp_subevent_stream_released_get_a2dp_cid(packet) == audio.cid && audio.used) {
            bd_addr_t address;
            memcpy(address, audio.address, BD_ADDR_LEN);
            printf("[audio] %s: its stream ended\n", bd_addr_to_str(address));
            audio_over();
            hid_classic_audio_drop(address); // it starts again from the beginning
        }
        break;

    case A2DP_SUBEVENT_SIGNALING_CONNECTION_RELEASED:
        if (a2dp_subevent_signaling_connection_released_get_a2dp_cid(packet) == audio.cid) {
            audio_over();
        }
        break;

    default:
        break;
    }
}

static void audio_on_avrcp_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                 uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_AVRCP_META) {
        return;
    }
    switch (hci_event_avrcp_meta_get_subevent_code(packet)) {
    case AVRCP_SUBEVENT_CONNECTION_ESTABLISHED: {
        bd_addr_t address;
        avrcp_subevent_connection_established_get_bd_addr(packet, address);
        uint8_t status = avrcp_subevent_connection_established_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[audio] %s: no buttons or volume (status 0x%02x)\n", bd_addr_to_str(address),
                   status);
            break;
        }
        if (!audio.used) {
            // Some connect this first.
            memset(&audio, 0, sizeof audio);
            audio.used   = true;
            audio.volume = TUNNEL_AUDIO_NO_VOLUME;
            memcpy(audio.address, address, BD_ADDR_LEN);
        } else if (!audio_is(address)) {
            break;
        }
        audio.avrcp_cid = avrcp_subevent_connection_established_get_avrcp_cid(packet);
        avrcp_target_support_event(audio.avrcp_cid,
                                   AVRCP_NOTIFICATION_EVENT_PLAYBACK_STATUS_CHANGED);
        avrcp_target_set_playback_status(audio.avrcp_cid, audio.streaming
                                                              ? AVRCP_PLAYBACK_STATUS_PLAYING
                                                              : AVRCP_PLAYBACK_STATUS_PAUSED);
        avrcp_controller_enable_notification(audio.avrcp_cid,
                                             AVRCP_NOTIFICATION_EVENT_VOLUME_CHANGED);
        break;
    }
    case AVRCP_SUBEVENT_CONNECTION_RELEASED:
        if (avrcp_subevent_connection_released_get_avrcp_cid(packet) == audio.avrcp_cid) {
            audio.avrcp_cid = 0;
        }
        break;
    default:
        break;
    }
}

// What the headphones do as the one who controls: their buttons.
static void audio_on_target_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                  uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_AVRCP_META || audio.avrcp_cid == 0) {
        return;
    }
    switch (hci_event_avrcp_meta_get_subevent_code(packet)) {
    case AVRCP_SUBEVENT_PLAY_STATUS_QUERY:
        avrcp_target_play_status(audio.avrcp_cid, 0, 0,
                                 audio.streaming ? AVRCP_PLAYBACK_STATUS_PLAYING
                                                 : AVRCP_PLAYBACK_STATUS_PAUSED);
        break;
    case AVRCP_SUBEVENT_OPERATION: {
        if (avrcp_subevent_operation_get_avrcp_cid(packet) != audio.avrcp_cid ||
            avrcp_subevent_operation_get_button_pressed(packet) == 0) {
            break; // let go: it was let go of below at once
        }
        uint8_t button = 0;
        switch (avrcp_subevent_operation_get_operation_id(packet)) {
        // Which of the two it sends goes by what it thinks plays, and a PC
        // goes on sending silence for a while after a pause.
        case AVRCP_OPERATION_ID_PLAY:
        case AVRCP_OPERATION_ID_PAUSE:
            button = AUDIO_BUTTON_PLAY_PAUSE;
            break;
        case AVRCP_OPERATION_ID_FORWARD:
            button = AUDIO_BUTTON_NEXT;
            break;
        case AVRCP_OPERATION_ID_BACKWARD:
            button = AUDIO_BUTTON_PREVIOUS;
            break;
        case AVRCP_OPERATION_ID_STOP:
            button = AUDIO_BUTTON_STOP;
            break;
        case AVRCP_OPERATION_ID_VOLUME_UP:
            button = AUDIO_BUTTON_VOLUME_UP;
            break;
        case AVRCP_OPERATION_ID_VOLUME_DOWN:
            button = AUDIO_BUTTON_VOLUME_DOWN;
            break;
        default:
            break;
        }
        if (button != 0) {
            // Some never say a button was let go.
            uint8_t none = 0;
            tunnel_node_device_report(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID, &button, 1);
            tunnel_node_device_report(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID, &none, 1);
        }
        break;
    }
    default:
        break;
    }
}

// What the headphones answer as the one being controlled: their volume.
static void audio_on_controller_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                      uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_AVRCP_META ||
        hci_event_avrcp_meta_get_subevent_code(packet) !=
            AVRCP_SUBEVENT_NOTIFICATION_VOLUME_CHANGED ||
        avrcp_subevent_notification_volume_changed_get_avrcp_cid(packet) != audio.avrcp_cid) {
        return;
    }
    audio.volume = avrcp_subevent_notification_volume_changed_get_absolute_volume(packet) &
                   TUNNEL_AUDIO_MAX_VOLUME;
    tunnel_node_audio_volume(audio.volume);
}

// =============================================================================
// Public API
// =============================================================================

static void audio_offer(uint8_t *record, size_t size)
{
    btstack_assert(de_get_len(record) <= size);
    (void)size;
    uint8_t status = sdp_register_service(record);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[audio] a service isn't offered: status 0x%02x\n", status);
    }
}

void audio_init(void)
{
    static uint8_t source[AUDIO_A2DP_RECORD_SIZE];
    static uint8_t target[AUDIO_AVRCP_RECORD_SIZE];
    static uint8_t controller[AUDIO_AVRCP_RECORD_SIZE];

    a2dp_source_init();
    a2dp_source_register_packet_handler(&audio_on_a2dp_event);
    avdtp_stream_endpoint_t *stream = a2dp_source_create_stream_endpoint(
        AVDTP_AUDIO, AVDTP_CODEC_SBC, AUDIO_SBC_CAPABILITIES, sizeof AUDIO_SBC_CAPABILITIES,
        audio_sbc_configuration, sizeof audio_sbc_configuration);
    btstack_assert(stream != NULL);
    avdtp_set_preferred_sampling_frequency(stream, AUDIO_RATE);
    audio_seid = avdtp_local_seid(stream);

    avrcp_init();
    avrcp_register_packet_handler(&audio_on_avrcp_event);
    avrcp_target_init();
    avrcp_target_register_packet_handler(&audio_on_target_event);
    avrcp_controller_init();
    avrcp_controller_register_packet_handler(&audio_on_controller_event);

    a2dp_source_create_sdp_record(source, sdp_create_service_record_handle(),
                                  AVDTP_SOURCE_FEATURE_MASK_PLAYER, NULL, NULL);
    audio_offer(source, sizeof source);
    avrcp_target_create_sdp_record(target, sdp_create_service_record_handle(),
                                   AVRCP_FEATURE_MASK_CATEGORY_PLAYER_OR_RECORDER, NULL, NULL);
    audio_offer(target, sizeof target);
    avrcp_controller_create_sdp_record(controller, sdp_create_service_record_handle(),
                                       AVRCP_FEATURE_MASK_CATEGORY_MONITOR_OR_AMPLIFIER, NULL,
                                       NULL);
    audio_offer(controller, sizeof controller);

    btstack_run_loop_set_timer_handler(&audio_send_timer, &audio_on_send_timer);
    btstack_run_loop_set_timer_handler(&audio_status_timer, &audio_on_status_timer);
    btstack_run_loop_set_timer_handler(&audio_ask_timer, &audio_on_ask_timer);
    btstack_run_loop_set_timer_handler(&audio_call_timer, &audio_on_call_timer);
#if !BLUETEETH_PC
    btstack_run_loop_set_timer_handler(&audio_first_timer, &audio_on_first_timer);
    audio_first_events.callback = &audio_on_first_answer;
    hci_add_event_handler(&audio_first_events);
#endif
}

bool audio_is_class(uint32_t class_of_device)
{
    return ((class_of_device >> AUDIO_MAJOR_SHIFT) & AUDIO_MAJOR_MASK) == AUDIO_MAJOR;
}

uint8_t audio_connect(const uint8_t address[6])
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    if (audio.used && !audio_is(target)) {
        return ERROR_CODE_CONNECTION_REJECTED_DUE_TO_LIMITED_RESOURCES;
    }
    uint16_t cid    = 0;
    uint8_t  status = a2dp_source_establish_stream(target, &cid);
    if (status != ERROR_CODE_SUCCESS) {
        return status;
    }
    uint16_t avrcp_cid = audio.used ? audio.avrcp_cid : 0; // some connect that first
    uint8_t  volume    = audio.used ? audio.volume : TUNNEL_AUDIO_NO_VOLUME;
    memset(&audio, 0, sizeof audio);
    audio.used      = true;
    audio.cid       = cid;
    audio.avrcp_cid = avrcp_cid;
    audio.volume    = volume;
    memcpy(audio.address, target, BD_ADDR_LEN);
    return ERROR_CODE_SUCCESS;
}

void audio_call(const uint8_t address[6])
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    if (audio.used || audio_asking || pairing_busy() || !hid_classic_is_bonded(target)) {
        printf("[audio] %s: not called\n", bd_addr_to_str(target));
        return;
    }
    uint8_t status = audio_connect(target);
    printf("[audio] %s: called (status 0x%02x)\n", bd_addr_to_str(target), status);
    if (status == ERROR_CODE_SUCCESS) {
        memcpy(audio_call_address, target, BD_ADDR_LEN);
        audio_timer(&audio_call_timer, AUDIO_CALL_MS);
    }
}

void audio_on_advert(const uint8_t address[6], bool public_address, int8_t rssi,
                     const uint8_t *advert, uint8_t length)
{
    uint8_t which[AUDIO_WATCH_MOST];
    size_t  count = audio_watch_heard(address, public_address, advert, length,
                                      btstack_run_loop_get_time_ms(), which);
    for (size_t i = 0; i < count; i++) {
        const uint8_t *one = audio_watch_address(which[i]);
        if (!audio_is(one)) { // some go on saying they're there while connected
            tunnel_node_audio_heard(one, rssi, audio.used);
        }
    }
}

void audio_link_ready(const uint8_t address[6])
{
    if (audio.used && !audio_is(address)) {
        return; // turned away once it asks for sound
    }
    memcpy(audio_ask_address, address, BD_ADDR_LEN);
    audio_asking = true;
    audio_timer(&audio_ask_timer, AUDIO_ASK_MS);
}

void audio_link_gone(const uint8_t address[6])
{
    if (audio_asking && memcmp(audio_ask_address, address, BD_ADDR_LEN) == 0) {
        audio_stop_asking();
    }
    if (audio_is(address)) {
        audio_over();
    }
}

bool audio_refuses(const uint8_t address[6])
{
    return audio_turned_any && audio.used && !audio_is(address) &&
           memcmp(audio_turned_away, address, BD_ADDR_LEN) == 0;
}

const uint8_t *audio_descriptor(uint16_t *length)
{
    *length = sizeof AUDIO_DESCRIPTOR;
    return AUDIO_DESCRIPTOR;
}

void audio_play(bool playing, uint16_t keep_ms)
{
    if (!audio.open) {
        return;
    }
    bool was      = audio.wanted;
    audio.wanted  = playing;
    audio.keep_ms = keep_ms;
    audio_queue_play(&audio_queue, playing && !audio.voice, keep_ms);
    if (!playing) {
        btstack_run_loop_remove_timer(&audio_status_timer);
        audio_pause();
    } else if (!was) {
        audio.quiet = 0;
        audio_timer(&audio_status_timer, AUDIO_STATUS_MS);
    }
    if (audio.told_state != (uint8_t)audio_queue.state) {
        audio_tell_status();
    }
}

void audio_data(const tunnel_audio_data_t *data)
{
    if (!audio.wanted || audio.voice) {
        return;
    }
    audio_queue_put(&audio_queue, data->number, data->frames, data->data, data->length);
    audio_start_if_wanted();
    if (audio.streaming) {
        audio_send_next();
    }
}

void audio_set_volume(uint8_t volume)
{
    if (audio.avrcp_cid != 0 && volume <= TUNNEL_AUDIO_MAX_VOLUME) {
        audio.volume = volume;
        avrcp_controller_set_absolute_volume(audio.avrcp_cid, volume);
    }
}

bool audio_format(tunnel_audio_format_t *format)
{
    if (!audio.open) {
        return false;
    }
    *format        = audio.format;
    format->volume = audio.volume;
    return true;
}

bool audio_playing(void)
{
    return audio.streaming;
}

bool audio_address(uint8_t address[6])
{
    if (!audio.open) {
        return false;
    }
    memcpy(address, audio.address, BD_ADDR_LEN);
    return true;
}

void audio_voice(bool on)
{
    if (!audio.open || on == audio.voice) {
        return;
    }
    audio.voice = on;
    audio_queue_play(&audio_queue, false, 0); // what waits is of before
    if (on) {
        audio_pause();
    } else if (audio.wanted) {
        audio_queue_play(&audio_queue, true, audio.keep_ms);
    }
}
