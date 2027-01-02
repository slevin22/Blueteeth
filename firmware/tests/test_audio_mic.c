/*
 * Tests of audio_mic: the test is the headphones, BTstack's Hands-Free
 * Profile, the radio's patch and the rest of the node.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio_mic.h"

#include <string.h>

#include "audio.h"
#include "audio_patch.h"
#include "fake_btstack.h"
#include "test_harness.h"
#include "tunnel_node.h"

// =============================================================================
// BTstack's Hands-Free Profile, and the rest of the node
// =============================================================================

enum { LINK = 0x0B, VOICE = 0x0C };

static const uint8_t HEADPHONES[6] = {0x02, 0x00, 0x00, 0x00, 0x00, 0x11};

static btstack_packet_handler_t on_hfp;
static btstack_packet_handler_t on_voice;

static struct {
    bool     here, patch_fits, radio_restarted, playing, waits, call;
    int      patches, connects, opens, closes, told, asked_to_send, sent, lost;
    uint8_t  state, reason;
    int      voices, damaged;
    uint16_t number;
    uint8_t  frame[TUNNEL_AUDIO_VOICE_LEN];
    uint8_t  packet[64];
} seen;

// clang-format off
bool audio_patch_load(void) { seen.patches++; return seen.patch_fits; }
bool audio_patch_radio_restarted(void) { return seen.radio_restarted; }
bool audio_playing(void) { return seen.playing; }
bool audio_address(uint8_t a[6]) { memcpy(a, HEADPHONES, 6); return seen.here; }
void audio_voice(bool on) { seen.waits = on; }
void tunnel_node_audio_mic(uint8_t s, uint8_t r) { seen.state = s; seen.reason = r; seen.told++; }
void tunnel_node_radio_lost(const char *w) { (void)w; seen.lost++; }

void rfcomm_init(void) {}
void hfp_ag_init(uint8_t c) { (void)c; }
void hfp_ag_init_supported_features(uint32_t f) { (void)f; }
void hfp_ag_init_codecs(uint8_t n, const uint8_t *c) { CHECK(n == 2 && c[1] == HFP_CODEC_MSBC); }
void hfp_ag_init_ag_indicators(int n, const hfp_ag_indicator_t *i) { CHECK(n == 7 && i[1].index == 2); }
void hfp_ag_register_packet_handler(btstack_packet_handler_t h) { on_hfp = h; }
void hfp_set_sco_packet_types(uint16_t t) { CHECK((t & (SCO_PACKET_TYPES_HV1 | SCO_PACKET_TYPES_HV3)) == 0); }
void hci_register_sco_packet_handler(btstack_packet_handler_t h) { on_voice = h; }
uint8_t hfp_ag_establish_service_level_connection(bd_addr_t a) { CHECK(memcmp(a, HEADPHONES, 6) == 0); seen.connects++; return 0; }
uint8_t hfp_ag_establish_audio_connection(hci_con_handle_t l) { CHECK(l == LINK && seen.call); seen.opens++; return 0; }
uint8_t hfp_ag_release_audio_connection(hci_con_handle_t l) { CHECK(l == LINK); seen.closes++; return 0; }
void hfp_ag_outgoing_call_initiated(void) {}
void hfp_ag_outgoing_call_established(void) { seen.call = true; }
void hfp_ag_outgoing_call_rejected(void) {}
void hfp_ag_terminate_call(void) { seen.call = false; }
uint16_t hci_get_sco_packet_length_for_connection(hci_con_handle_t v) { CHECK(v == VOICE); return 63; }
void hci_request_sco_can_send_now_event_for_con_handle(hci_con_handle_t v) { CHECK(v == VOICE); seen.asked_to_send++; }
void hci_reserve_packet_buffer(void) {}
uint8_t *hci_get_outgoing_packet_buffer(void) { return seen.packet; }
uint8_t hci_send_sco_packet_buffer(int s) { CHECK(s == 63); seen.sent++; return 0; }
// clang-format on

void tunnel_node_audio_voice(uint16_t number, bool damaged, const uint8_t *frame)
{
    seen.number = number;
    seen.voices++;
    seen.damaged += damaged ? 1 : 0;
    memcpy(seen.frame, frame, sizeof seen.frame);
}

// =============================================================================
// Helpers
// =============================================================================

static void hfp(uint8_t subevent, const uint8_t *rest, size_t length)
{
    uint8_t packet[32] = {HCI_EVENT_HFP_META, (uint8_t)(1 + length), subevent};
    memcpy(&packet[3], rest, length);
    on_hfp(HCI_EVENT_PACKET, 0, packet, (uint16_t)(3 + length));
}

static void connects(uint8_t status)
{
    const uint8_t *a      = HEADPHONES;
    const uint8_t  rest[] = {LINK, 0, status, a[5], a[4], a[3], a[2], a[1], a[0]};
    hfp(HFP_SUBEVENT_SERVICE_LEVEL_CONNECTION_ESTABLISHED, rest, sizeof rest);
}

static void opens(uint8_t status, uint8_t codec)
{
    const uint8_t *a      = HEADPHONES;
    const uint8_t  rest[] = {LINK, 0,    status, VOICE, 0, a[5], a[4], a[3], a[2],
                             a[1], a[0], codec,  0,     0, 60,   0,    60,   0};
    hfp(HFP_SUBEVENT_AUDIO_CONNECTION_ESTABLISHED, rest, sizeof rest);
}

static void closes(void)
{
    const uint8_t rest[] = {LINK, 0, VOICE, 0};
    hfp(HFP_SUBEVENT_AUDIO_CONNECTION_RELEASED, rest, sizeof rest);
}

// A packet with `frames` frames comes from the headphones.
static void speaks(uint8_t status, int frames)
{
    uint8_t packet[3 + 2 * TUNNEL_AUDIO_VOICE_LEN] = {VOICE, (uint8_t)(status << 4)};
    packet[2]                                      = (uint8_t)(frames * TUNNEL_AUDIO_VOICE_LEN);
    packet[3] = packet[3 + TUNNEL_AUDIO_VOICE_LEN] = 0x01;
    on_voice(HCI_SCO_DATA_PACKET, 0, packet, (uint16_t)(3 + packet[2]));
}

static void can_send(void)
{
    uint8_t packet[] = {HCI_EVENT_SCO_CAN_SEND_NOW, 2, VOICE, 0};
    on_voice(HCI_EVENT_PACKET, 0, packet, sizeof packet);
}

static void setup(void)
{
    fake_reset();
    audio_mic_gone();
    memset(&seen, 0, sizeof seen);
    seen.here       = true;
    seen.patch_fits = true;
}

static void setup_open(void)
{
    setup();
    audio_mic_set(true);
    connects(0);
    opens(0, HFP_CODEC_MSBC);
}

// =============================================================================
// Tests
// =============================================================================

static void it_opens_once_the_good_sound_has_stopped(void)
{
    setup();
    seen.playing = true;
    audio_mic_set(true);
    CHECK(seen.waits && seen.state == TUNNEL_MIC_OPENING && seen.connects == 1);
    connects(0);
    fake_pass(100);
    CHECK(seen.opens == 0);
    seen.playing = false;
    fake_pass(100);
    CHECK(seen.opens == 1);
    opens(0, HFP_CODEC_MSBC);
    CHECK(seen.state == TUNNEL_MIC_OPEN && seen.asked_to_send == 1);

    audio_mic_set(false);
    CHECK(seen.state == TUNNEL_MIC_CLOSED && seen.closes == 1 && seen.waits);
    closes();
    CHECK(!seen.waits && !seen.call);
    audio_mic_set(true); // the profile's connection stayed
    CHECK(seen.connects == 1 && seen.opens == 2 && !fake_timer_added_twice());
}

static void voice_goes_both_ways(void)
{
    setup_open();
    speaks(0, 1);
    speaks(1, 2);
    CHECK(seen.voices == 3 && seen.damaged == 2 && seen.number == 2 && seen.frame[0] == 0x01);

    can_send(); // nothing to play yet: silence
    CHECK(seen.sent == 1 && seen.asked_to_send == 2);
    CHECK(seen.packet[0] == VOICE && seen.packet[2] == 60);
    CHECK(seen.packet[3] == 0x01 && seen.packet[4] == 0x08 && seen.packet[5] == 0xAD);
    CHECK(seen.packet[8] == 0xC5);
    uint8_t frame[TUNNEL_AUDIO_VOICE_LEN] = {0};
    for (uint8_t i = 1; i <= 3; i++) {
        frame[2] = i;
        audio_mic_voice(frame);
        if (i < 3) {
            can_send();
            CHECK(seen.packet[5] == 0xAD); // until three wait
        }
    }
    static const uint8_t sequence[] = {0xF8, 0x08, 0x38};
    for (uint8_t i = 1; i <= 3; i++) {
        can_send();
        CHECK(seen.packet[5] == i && seen.packet[4] == sequence[i - 1]);
    }
    can_send();
    CHECK(seen.packet[5] == 0xAD);

    for (uint8_t i = 1; i <= 8; i++) { // more than there is room for: the oldest go
        frame[2] = i;
        audio_mic_voice(frame);
    }
    can_send();
    CHECK(seen.packet[5] == 3);
}

static void headphones_without_one_are_left_alone(void)
{
    setup();
    audio_mic_set(true);
    for (int i = 0; i < 3; i++) {
        connects(0x66);
        fake_pass(1000);
    }
    CHECK(seen.state == TUNNEL_MIC_REFUSED && seen.reason == TUNNEL_MIC_NO_ANSWER);
    CHECK(!seen.waits && seen.connects == 3);
    fake_pass(20000);
    CHECK(seen.connects == 3);

    setup(); // one that says nothing at all
    audio_mic_set(true);
    fake_pass(12000);
    CHECK(seen.state == TUNNEL_MIC_REFUSED && !seen.waits);

    setup(); // and one with the older quality only
    audio_mic_set(true);
    connects(0);
    opens(0, HFP_CODEC_CVSD);
    CHECK(seen.reason == TUNNEL_MIC_NARROW && seen.closes == 1);
}

static void a_radio_the_patch_doesnt_fit_opens_none(void)
{
    setup();
    seen.patch_fits = false;
    audio_mic_set(true);
    CHECK(seen.state == TUNNEL_MIC_REFUSED && seen.reason == TUNNEL_MIC_RADIO);
    CHECK(seen.connects == 0 && !seen.waits);
    seen.patch_fits = true;
    audio_mic_set(true);
    CHECK(seen.connects == 1);
}

static void one_that_ends_is_opened_again_a_few_times(void)
{
    setup_open();
    for (int i = 0; i < 2; i++) {
        closes();
        CHECK(seen.state == TUNNEL_MIC_OPENING && seen.waits);
        fake_pass(1000);
        CHECK(seen.opens == 2 + i);
        opens(0, HFP_CODEC_MSBC);
        speaks(0, 1);
    }
    closes();
    CHECK(seen.state == TUNNEL_MIC_REFUSED && seen.reason == TUNNEL_MIC_LOST && !seen.waits);
}

static void a_radio_that_crashed_restarts_the_node(void)
{
    setup_open();
    for (int i = 0; i < 5; i++) {
        speaks(0, 1);
        fake_pass(1000);
    }
    CHECK(seen.lost == 0 && seen.state == TUNNEL_MIC_OPEN);
    seen.radio_restarted = true;
    fake_pass(1000);
    CHECK(seen.lost == 1);

    setup_open(); // the link is there, but nothing comes
    fake_pass(5000);
    CHECK(seen.state == TUNNEL_MIC_REFUSED && seen.reason == TUNNEL_MIC_LOST && seen.lost == 0);
}

int main(void)
{
    RUN_TEST(it_opens_once_the_good_sound_has_stopped);
    RUN_TEST(voice_goes_both_ways);
    RUN_TEST(headphones_without_one_are_left_alone);
    RUN_TEST(a_radio_the_patch_doesnt_fit_opens_none);
    RUN_TEST(one_that_ends_is_opened_again_a_few_times);
    RUN_TEST(a_radio_that_crashed_restarts_the_node);
    return test_harness_summary();
}
