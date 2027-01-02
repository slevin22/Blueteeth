/*
 * The microphone of headphones. See audio_mic.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio_mic.h"

#include <stdio.h>
#include <string.h>

#include "audio.h"
#include "audio_patch.h"
#include "btstack.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    MIC_RFCOMM_CHANNEL = 1, // no service record names it: the node connects

    MIC_TICK_MS   = 1000,
    MIC_STEP_MS   = 20,
    MIC_PAUSE_MS  = 1000,  // for the sound to stop first
    MIC_ANSWER_MS = 10000, // for the headphones to take a voice link
    MIC_SILENT_MS = 3000,  // packets come all the time while it's open
    MIC_STEADY_MS = 30000, // open this long: its end is no failure
    MIC_TRIES     = 3,

    MIC_HEADER     = 3, // of a voice packet: handle and length
    MIC_FRAMES     = 6, // 45 ms
    MIC_KEPT       = 3, // waiting before the first is played, and after a gap
    MIC_LOST_SHIFT = 4, // the packet's status, in its second byte
    MIC_LOST_MASK  = 0x03,
};

// HFP 1.7.1, 5.7.2: each frame starts with 0x01 and one of these in turn.
static const uint8_t MIC_SEQUENCE[] = {0x08, 0x38, 0xC8, 0xF8};
enum { MIC_SYNC = 0x01 };

// Silence in mSBC, after those two bytes.
// clang-format off
static const uint8_t MIC_SILENCE[TUNNEL_AUDIO_VOICE_LEN - 2] = {
    0xAD, 0x00, 0x00, 0xC5, 0x00, 0x00, 0x00, 0x00, 0x77, 0x6D, 0xB6, 0xDD, 0xDB, 0x6D, 0xB7, 0x76,
    0xDB, 0x6D, 0xDD, 0xB6, 0xDB, 0x77, 0x6D, 0xB6, 0xDD, 0xDB, 0x6D, 0xB7, 0x76, 0xDB, 0x6D, 0xDD,
    0xB6, 0xDB, 0x77, 0x6D, 0xB6, 0xDD, 0xDB, 0x6D, 0xB7, 0x76, 0xDB, 0x6D, 0xDD, 0xB6, 0xDB, 0x77,
    0x6D, 0xB6, 0xDD, 0xDB, 0x6D, 0xB7, 0x76, 0xDB, 0x6C, 0x00,
};
// clang-format on

// =============================================================================
// State
// =============================================================================

typedef struct {
    bool             wanted;
    uint8_t          state; // TUNNEL_MIC_*
    bd_addr_t        address;
    bool             connecting; // the profile's connection was asked for
    hci_con_handle_t link;       // ...and is there
    bool             asked;      // a voice link was
    hci_con_handle_t voice;      // ...and is there
    uint32_t         since_ms;   // in this state
    uint8_t          tries;
    uint32_t         heard_ms;
    uint16_t         number;
    uint8_t          sequence;

    uint8_t frames[MIC_FRAMES][TUNNEL_AUDIO_VOICE_LEN - 2];
    uint8_t first;
    uint8_t count;
    bool    playing; // MIC_KEPT of them waited
} mic_t;

static mic_t mic = {.link = HCI_CON_HANDLE_INVALID, .voice = HCI_CON_HANDLE_INVALID};
static bool  mic_started; // the profile runs
static btstack_timer_source_t mic_timer;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t mic_for_ms(uint32_t since_ms)
{
    return btstack_run_loop_get_time_ms() - since_ms;
}

static void mic_look_in(uint32_t ms)
{
    btstack_run_loop_remove_timer(&mic_timer);
    btstack_run_loop_set_timer(&mic_timer, ms);
    btstack_run_loop_add_timer(&mic_timer);
}

static void mic_is(uint8_t state, uint8_t reason)
{
    mic.state    = state;
    mic.since_ms = btstack_run_loop_get_time_ms();
    tunnel_node_audio_mic(state, reason);
}

// Ends the voice link, or the asking for one.
static void mic_hang_up(void)
{
    if (mic.asked && mic.link != HCI_CON_HANDLE_INVALID) {
        hfp_ag_terminate_call();
        (void)hfp_ag_release_audio_connection(mic.link); // refused: nothing to end yet
    }
}

static void mic_refuse(uint8_t reason)
{
    printf("[audio] no microphone (%u)\n", reason);
    mic.wanted = false;
    mic_hang_up();
    audio_voice(false);
    mic_is(TUNNEL_MIC_REFUSED, reason);
}

// It didn't work, or ended by itself: once more, at the next look.
static void mic_failed(uint8_t reason)
{
    if (!mic.wanted) {
        return;
    }
    if (++mic.tries >= MIC_TRIES) {
        mic_refuse(reason);
        return;
    }
    mic_is(TUNNEL_MIC_OPENING, 0);
}

// The next thing to do towards an open microphone.
static void mic_step(void)
{
    if (mic.state != TUNNEL_MIC_OPENING) {
        return;
    }
    if (mic.link == HCI_CON_HANDLE_INVALID) {
        if (!mic.connecting) {
            uint8_t status = hfp_ag_establish_service_level_connection(mic.address);
            mic.connecting = status == ERROR_CODE_SUCCESS;
            if (!mic.connecting) {
                mic_refuse(TUNNEL_MIC_NO_ANSWER);
            }
        }
        return;
    }
    if (mic.asked) {
        return;
    }
    if (audio_playing() && mic_for_ms(mic.since_ms) < MIC_PAUSE_MS) {
        mic_look_in(MIC_STEP_MS);
        return;
    }
    // Some open their microphone for a call only.
    mic.asked = true;
    hfp_ag_outgoing_call_initiated();
    hfp_ag_outgoing_call_established();
    if (hfp_ag_establish_audio_connection(mic.link) != ERROR_CODE_SUCCESS) {
        hfp_ag_terminate_call();
        mic.asked = false;
        mic_failed(TUNNEL_MIC_NO_ANSWER);
    }
}

static void mic_on_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    if (mic.voice != HCI_CON_HANDLE_INVALID && audio_patch_radio_restarted()) {
        // It tells nobody: every connection is dead, and looks alive.
        tunnel_node_radio_lost("the radio crashed while a microphone was in use; restarting");
        return;
    }
    if (mic.state == TUNNEL_MIC_OPEN && mic_for_ms(mic.heard_ms) > MIC_SILENT_MS) {
        mic_refuse(TUNNEL_MIC_LOST);
    } else if (mic.state == TUNNEL_MIC_OPENING && mic_for_ms(mic.since_ms) > MIC_ANSWER_MS) {
        mic.connecting = false;
        mic_refuse(TUNNEL_MIC_NO_ANSWER);
    }
    mic_step();
    if (mic.state == TUNNEL_MIC_OPEN || mic.state == TUNNEL_MIC_OPENING ||
        mic.voice != HCI_CON_HANDLE_INVALID) {
        mic_look_in(mic.state == TUNNEL_MIC_OPENING && audio_playing() ? MIC_STEP_MS : MIC_TICK_MS);
    }
}

// The next frame to play, or silence.
static const uint8_t *mic_next_frame(void)
{
    if (!mic.playing || mic.count == 0) {
        mic.playing = false;
        return MIC_SILENCE;
    }
    const uint8_t *frame = mic.frames[mic.first];
    mic.first            = (uint8_t)((mic.first + 1) % MIC_FRAMES);
    mic.count--;
    return frame;
}

static void mic_ask_to_send(void)
{
    hci_request_sco_can_send_now_event_for_con_handle(mic.voice);
}

// The radio takes one more: it asks as often as frames are played.
static void mic_send(void)
{
    if (mic.voice == HCI_CON_HANDLE_INVALID) {
        return;
    }
    hci_reserve_packet_buffer();
    uint8_t *packet = hci_get_outgoing_packet_buffer();
    little_endian_store_16(packet, 0, mic.voice);
    packet[2]              = TUNNEL_AUDIO_VOICE_LEN;
    packet[MIC_HEADER]     = MIC_SYNC;
    packet[MIC_HEADER + 1] = MIC_SEQUENCE[mic.sequence];
    mic.sequence           = (uint8_t)((mic.sequence + 1) % sizeof MIC_SEQUENCE);
    memcpy(&packet[MIC_HEADER + 2], mic_next_frame(), TUNNEL_AUDIO_VOICE_LEN - 2);
    hci_send_sco_packet_buffer(MIC_HEADER + TUNNEL_AUDIO_VOICE_LEN);
    mic_ask_to_send();
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void mic_on_voice(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type == HCI_EVENT_PACKET) {
        if (hci_event_packet_get_type(packet) == HCI_EVENT_SCO_CAN_SEND_NOW) {
            mic_send();
        }
        return;
    }
    if (packet_type != HCI_SCO_DATA_PACKET || mic.state != TUNNEL_MIC_OPEN) {
        return;
    }
    mic.heard_ms = btstack_run_loop_get_time_ms();
    bool damaged = (packet[1] >> MIC_LOST_SHIFT & MIC_LOST_MASK) != 0;
    for (uint16_t at = MIC_HEADER; at + TUNNEL_AUDIO_VOICE_LEN <= size;
         at          = (uint16_t)(at + TUNNEL_AUDIO_VOICE_LEN)) {
        tunnel_node_audio_voice(mic.number++, damaged, &packet[at]);
    }
}

static void mic_on_connected(const uint8_t *packet)
{
    bd_addr_t address;
    hfp_subevent_service_level_connection_established_get_bd_addr(packet, address);
    hci_con_handle_t link =
        hfp_subevent_service_level_connection_established_get_acl_handle(packet);
    uint8_t status = hfp_subevent_service_level_connection_established_get_status(packet);
    if (memcmp(address, mic.address, BD_ADDR_LEN) != 0) {
        return;
    }
    mic.connecting = false;
    if (status != ERROR_CODE_SUCCESS) {
        printf("[audio] %s: no headset connection (status 0x%02x)\n", bd_addr_to_str(address),
               status);
        mic_failed(TUNNEL_MIC_NO_ANSWER);
        return;
    }
    mic.link = link;
    mic_step();
}

static void mic_on_opened(const uint8_t *packet)
{
    uint8_t status = hfp_subevent_audio_connection_established_get_status(packet);
    if (status != ERROR_CODE_SUCCESS) {
        printf("[audio] no voice link (status 0x%02x)\n", status);
        hfp_ag_terminate_call();
        mic.asked = false;
        mic_failed(TUNNEL_MIC_NO_ANSWER);
        return;
    }
    mic.voice = hfp_subevent_audio_connection_established_get_sco_handle(packet);
    if (!mic.wanted) {
        mic_hang_up();
        return;
    }
    if (hfp_subevent_audio_connection_established_get_negotiated_codec(packet) != HFP_CODEC_MSBC ||
        hci_get_sco_packet_length_for_connection(mic.voice) !=
            MIC_HEADER + TUNNEL_AUDIO_VOICE_LEN) {
        mic_refuse(TUNNEL_MIC_NARROW); // and the radio's patch doesn't do those
        return;
    }
    mic.number   = 0;
    mic.sequence = 0;
    mic.count    = 0;
    mic.playing  = false;
    mic.heard_ms = btstack_run_loop_get_time_ms();
    mic_is(TUNNEL_MIC_OPEN, 0);
    mic_ask_to_send();
}

static void mic_on_closed(void)
{
    bool steady = mic.state == TUNNEL_MIC_OPEN && mic_for_ms(mic.since_ms) > MIC_STEADY_MS;
    mic.voice   = HCI_CON_HANDLE_INVALID;
    mic.asked   = false;
    hfp_ag_terminate_call();
    if (mic.wanted) {
        mic.tries = steady ? 0 : mic.tries;
        mic_failed(TUNNEL_MIC_LOST);
    } else {
        audio_voice(false);
    }
}

static void mic_on_hfp_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_HFP_META) {
        return;
    }
    switch (hci_event_hfp_meta_get_subevent_code(packet)) {
    case HFP_SUBEVENT_SERVICE_LEVEL_CONNECTION_ESTABLISHED:
        mic_on_connected(packet);
        break;
    case HFP_SUBEVENT_SERVICE_LEVEL_CONNECTION_RELEASED:
        mic.link       = HCI_CON_HANDLE_INVALID;
        mic.connecting = false;
        mic.asked      = false;
        if (mic.state == TUNNEL_MIC_OPENING) {
            mic_failed(TUNNEL_MIC_NO_ANSWER);
        }
        break;
    case HFP_SUBEVENT_AUDIO_CONNECTION_ESTABLISHED:
        mic_on_opened(packet);
        break;
    case HFP_SUBEVENT_AUDIO_CONNECTION_RELEASED:
        mic_on_closed();
        break;
    case HFP_SUBEVENT_PLACE_CALL_WITH_NUMBER:
        hfp_ag_outgoing_call_rejected(); // from a button: there is no phone
        break;
    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

// The profile, as the phone's side.
static void mic_start_profile(void)
{
    // index, name, least, most, now, mandatory, enabled, changed (as BTstack's example has them)
    static const hfp_ag_indicator_t indicators[] = {
        {1, "service", 0, 1, 1, 0, 0, 0},   {2, "call", 0, 1, 0, 1, 1, 0},
        {3, "callsetup", 0, 3, 0, 1, 1, 0}, {4, "battchg", 0, 5, 3, 0, 0, 0},
        {5, "signal", 0, 5, 5, 0, 1, 0},    {6, "roam", 0, 1, 0, 0, 1, 0},
        {7, "callheld", 0, 2, 0, 1, 1, 0},
    };
    static const uint8_t codecs[] = {HFP_CODEC_CVSD, HFP_CODEC_MSBC};

    rfcomm_init();
    hfp_ag_init(MIC_RFCOMM_CHANNEL);
    hfp_ag_init_supported_features((1u << HFP_AGSF_ESCO_S4) | (1u << HFP_AGSF_CODEC_NEGOTIATION));
    hfp_ag_init_codecs(sizeof codecs, codecs);
    hfp_ag_init_ag_indicators(sizeof indicators / sizeof indicators[0], indicators);
    hfp_ag_register_packet_handler(&mic_on_hfp_event);
    // The older kind of voice link stops after a few packets (third_party/cyw43439-btpatch).
    hfp_set_sco_packet_types(SCO_PACKET_TYPES_EV3 | SCO_PACKET_TYPES_2EV3);
    hci_register_sco_packet_handler(&mic_on_voice);
    btstack_run_loop_set_timer_handler(&mic_timer, &mic_on_timer);
    mic_started = true;
}

void audio_mic_set(bool on)
{
    if (on == mic.wanted) {
        if (mic_started) {
            tunnel_node_audio_mic(mic.state, 0);
        }
        return;
    }
    if (!on) {
        mic.wanted = false;
        mic_hang_up();
        if (mic.voice == HCI_CON_HANDLE_INVALID) {
            audio_voice(false); // else once it has ended
        }
        mic_is(TUNNEL_MIC_CLOSED, 0);
        return;
    }
    if (!audio_address(mic.address)) {
        return; // they have just gone
    }
    if (!audio_patch_load()) {
        mic_refuse(TUNNEL_MIC_RADIO);
        return;
    }
    if (!mic_started) {
        mic_start_profile();
    }
    mic.wanted = true;
    mic.tries  = 0;
    audio_voice(true);
    mic_is(TUNNEL_MIC_OPENING, 0);
    mic_look_in(MIC_TICK_MS);
    mic_step();
}

void audio_mic_voice(const uint8_t *frame)
{
    if (mic.state != TUNNEL_MIC_OPEN) {
        return;
    }
    if (mic.count == MIC_FRAMES) { // the computer's clock is the faster one
        mic.first = (uint8_t)((mic.first + 1) % MIC_FRAMES);
        mic.count--;
    }
    memcpy(mic.frames[(mic.first + mic.count) % MIC_FRAMES], &frame[2], TUNNEL_AUDIO_VOICE_LEN - 2);
    mic.count++;
    mic.playing = mic.playing || mic.count >= MIC_KEPT;
}

void audio_mic_gone(void)
{
    if (mic_started) {
        btstack_run_loop_remove_timer(&mic_timer);
        hfp_ag_terminate_call();
    }
    memset(&mic, 0, sizeof mic);
    mic.link  = HCI_CON_HANDLE_INVALID;
    mic.voice = HCI_CON_HANDLE_INVALID;
}
