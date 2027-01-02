/*
 * Tests of audio: the test is the headphones, BTstack's A2DP and AVRCP, and
 * the rest of the node.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio.h"

#include <string.h>

#include "audio_queue.h"
#include "audio_watch.h"
#include "fake_btstack.h"
#include "hid_classic.h"
#include "pairing.h"
#include "test_harness.h"
#include "tunnel_node.h"

// =============================================================================
// BTstack's A2DP and AVRCP, and the rest of the node
// =============================================================================

enum { CID = 7, OTHER_CID = 8, AVRCP_CID = 3, SEID = 1, ROOM = 680, KEEP = 64 };

static const uint8_t HEADPHONES[6] = {0x02, 0x00, 0x00, 0x00, 0x00, 0x11};
static const uint8_t OTHERS[6]     = {0x02, 0x00, 0x00, 0x00, 0x00, 0x22};

static btstack_packet_handler_t on_a2dp;
static btstack_packet_handler_t on_avrcp;
static btstack_packet_handler_t on_target;
static btstack_packet_handler_t on_controller;

static struct {
    int      cancels, connects, starts, pauses, ups, downs, drops, failures, sent, statuses, antenna;
    bool     wants_to_send, full, pairing;
    uint32_t stamp;
    uint8_t  volume, told_volume;
    int      heards;
    int8_t   heard_rssi;
    bool     heard_taken;
    uint8_t  heard[6];
    uint8_t  reports[16];
    int      report_count;
    tunnel_audio_status_t status;
} seen;

// clang-format off
void a2dp_source_init(void) {}
void a2dp_source_register_packet_handler(btstack_packet_handler_t h) { on_a2dp = h; }
void a2dp_source_create_sdp_record(uint8_t *r, uint32_t h, uint16_t f, const char *n, const char *p) { (void)h, (void)f, (void)n, (void)p; de_create_sequence(r); }
uint8_t a2dp_source_establish_stream(bd_addr_t a, uint16_t *cid) { (void)a; *cid = CID; seen.connects++; return 0; }
uint8_t a2dp_source_start_stream(uint16_t c, uint8_t s) { (void)c, (void)s; seen.starts++; return 0; }
uint8_t a2dp_source_pause_stream(uint16_t c, uint8_t s) { (void)c, (void)s; seen.pauses++; return 0; }
void a2dp_source_stream_endpoint_request_can_send_now(uint16_t c, uint8_t s) { (void)c, (void)s; seen.wants_to_send = true; }
int a2dp_max_media_payload_size(uint16_t c, uint8_t s) { (void)c, (void)s; return ROOM; }
void avdtp_set_preferred_sampling_frequency(avdtp_stream_endpoint_t *s, uint32_t f) { (void)s; CHECK(f == 48000); }
uint8_t avdtp_local_seid(const avdtp_stream_endpoint_t *s) { (void)s; return SEID; }
void avrcp_init(void) {}
void avrcp_register_packet_handler(btstack_packet_handler_t h) { on_avrcp = h; }
void avrcp_target_init(void) {}
void avrcp_target_register_packet_handler(btstack_packet_handler_t h) { on_target = h; }
void avrcp_controller_init(void) {}
void avrcp_controller_register_packet_handler(btstack_packet_handler_t h) { on_controller = h; }
void avrcp_target_create_sdp_record(uint8_t *r, uint32_t h, uint16_t f, const char *n, const char *p) { (void)h, (void)f, (void)n, (void)p; de_create_sequence(r); }
void avrcp_controller_create_sdp_record(uint8_t *r, uint32_t h, uint16_t f, const char *n, const char *p) { (void)h, (void)f, (void)n, (void)p; de_create_sequence(r); }
uint8_t avrcp_connect(bd_addr_t a, uint16_t *cid) { (void)a; *cid = AVRCP_CID; return 0; }
uint8_t avrcp_target_support_event(uint16_t c, avrcp_notification_event_id_t e) { (void)c, (void)e; return 0; }
uint8_t avrcp_target_set_playback_status(uint16_t c, avrcp_playback_status_t s) { (void)c, (void)s; return 0; }
uint8_t avrcp_target_play_status(uint16_t c, uint32_t l, uint32_t p, avrcp_playback_status_t s) { (void)c, (void)l, (void)p, (void)s; return 0; }
uint8_t avrcp_controller_enable_notification(uint16_t c, avrcp_notification_event_id_t e) { (void)c, (void)e; return 0; }
uint8_t avrcp_controller_set_absolute_volume(uint16_t c, uint8_t v) { (void)c; seen.volume = v; return 0; }

void hid_classic_audio_up(const uint8_t a[6]) { CHECK(memcmp(a, HEADPHONES, 6) == 0); seen.ups++; }
void hid_classic_audio_down(const uint8_t a[6]) { (void)a; seen.downs++; }
void hid_classic_audio_drop(const uint8_t a[6]) { (void)a; seen.drops++; }
void hid_classic_cancel_pair(const uint8_t a[6]) { CHECK(memcmp(a, HEADPHONES, 6) == 0); seen.cancels++; }
bool hid_classic_is_bonded(const uint8_t a[6]) { return memcmp(a, HEADPHONES, 6) == 0; }
bool pairing_busy(void) { return seen.pairing; }
void pairing_secured(const uint8_t a[6]) { (void)a; }
void pairing_failed(const uint8_t a[6], uint8_t s) { (void)a, (void)s; seen.failures++; }
void tunnel_node_log(uint8_t l, const char *t) { (void)l, (void)t; }
void tunnel_node_audio_changed(void) { seen.antenna++; }
void tunnel_node_audio_heard(const uint8_t a[6], int8_t r, bool t) { memcpy(seen.heard, a, 6); seen.heard_rssi = r; seen.heard_taken = t; seen.heards++; }
void tunnel_node_audio_volume(uint8_t v) { seen.told_volume = v; }
void tunnel_node_audio_status(const tunnel_audio_status_t *s) { seen.status = *s; seen.statuses++; }
// clang-format on

avdtp_stream_endpoint_t *
a2dp_source_create_stream_endpoint(avdtp_media_type_t type, avdtp_media_codec_type_t codec,
                                   const uint8_t *capabilities, uint16_t capabilities_length,
                                   uint8_t *configuration, uint16_t configuration_length)
{
    static avdtp_stream_endpoint_t stream;
    (void)type, (void)capabilities, (void)configuration, (void)configuration_length;
    CHECK(codec == AVDTP_CODEC_SBC && capabilities_length == 4);
    return &stream;
}

uint8_t a2dp_source_stream_send_media_payload_rtp(uint16_t cid, uint8_t seid, uint8_t marker,
                                                  uint32_t timestamp, uint8_t *payload,
                                                  uint16_t length)
{
    (void)marker, (void)length;
    CHECK(cid == CID && seid == SEID && payload[0] == 6);
    if (seen.full) {
        return BTSTACK_ACL_BUFFERS_FULL;
    }
    seen.sent++;
    seen.stamp = timestamp;
    return ERROR_CODE_SUCCESS;
}

void tunnel_node_device_report(uint8_t transport, uint16_t id, const uint8_t *report,
                               uint16_t length)
{
    CHECK(transport == TUNNEL_TRANSPORT_CLASSIC && id == AUDIO_DEVICE_ID && length == 1);
    if (seen.report_count < (int)sizeof seen.reports) {
        seen.reports[seen.report_count++] = report[0];
    }
}

// =============================================================================
// Helpers
// =============================================================================

static void event(btstack_packet_handler_t to, uint8_t meta, uint8_t subevent, const uint8_t *rest,
                  size_t length)
{
    uint8_t packet[32] = {meta, (uint8_t)(1 + length), subevent};
    memcpy(&packet[3], rest, length);
    to(HCI_EVENT_PACKET, 0, packet, (uint16_t)(3 + length));
}

#define A2DP(subevent, ...)                                                                        \
    event(on_a2dp, HCI_EVENT_A2DP_META, subevent, (const uint8_t[]){__VA_ARGS__},                  \
          sizeof((const uint8_t[]){__VA_ARGS__}))
#define AVRCP(handler, subevent, ...)                                                              \
    event(handler, HCI_EVENT_AVRCP_META, subevent, (const uint8_t[]){__VA_ARGS__},                 \
          sizeof((const uint8_t[]){__VA_ARGS__}))

static void signals(uint8_t cid, const uint8_t *a, uint8_t status)
{
    A2DP(A2DP_SUBEVENT_SIGNALING_CONNECTION_ESTABLISHED, cid, 0, a[5], a[4], a[3], a[2], a[1], a[0],
         0x0B, 0, status);
}

static void opens(void)
{
    signals(CID, HEADPHONES, 0);
    A2DP(A2DP_SUBEVENT_SIGNALING_MEDIA_CODEC_SBC_CONFIGURATION, CID, 0, SEID, 1, 0, 0, 0x80, 0xBB,
         AVDTP_CHANNEL_MODE_JOINT_STEREO, 2, 16, 8, 1, 2, 53);
    const uint8_t *a = HEADPHONES;
    A2DP(A2DP_SUBEVENT_STREAM_ESTABLISHED, CID, 0, a[5], a[4], a[3], a[2], a[1], a[0], SEID, 1, 0);
    AVRCP(on_avrcp, AVRCP_SUBEVENT_CONNECTION_ESTABLISHED, 0, AVRCP_CID, 0, a[5], a[4], a[3], a[2],
          a[1], a[0], 0x0B, 0);
}

static void setup(void)
{
    fake_reset();
    audio_link_gone(HEADPHONES); // the last test's
    audio_init();
    memset(&seen, 0, sizeof seen);
}

static void sound(uint16_t number)
{
    static const uint8_t      frames[6 * 4];
    const tunnel_audio_data_t data = {
        .number = number, .frames = 6, .data = frames, .length = sizeof frames};
    audio_data(&data);
}

// Lets a millisecond at a time pass, sending what is asked for.
static void plays(uint32_t ms)
{
    for (uint32_t i = 0; i < ms; i++) {
        fake_pass(1);
        while (seen.wants_to_send) {
            seen.wants_to_send = false;
            A2DP(A2DP_SUBEVENT_STREAMING_CAN_SEND_MEDIA_PACKET_NOW, CID, 0, SEID);
            if (seen.full) {
                break;
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

static void it_is_announced_once_its_stream_is_open(void)
{
    setup();
    tunnel_audio_format_t format;
    CHECK(audio_connect(HEADPHONES) == 0 && !audio_format(&format));
    opens();
    CHECK(seen.ups == 1 && audio_format(&format));
    CHECK(format.rate == 48000 && format.channels == 3 && format.allocation == 0);
    CHECK(format.blocks == 16 && format.subbands == 8 && format.bitpool_max == 53);
    CHECK(format.max_payload == ROOM - 1 && format.volume == TUNNEL_AUDIO_NO_VOLUME);
}

static void sound_goes_out_at_its_pace(void)
{
    setup();
    opens();
    audio_play(true, KEEP);
    CHECK(seen.starts == 0); // nothing to play yet
    uint16_t number = 0;
    sound(number++);
    CHECK(seen.starts == 1);
    A2DP(A2DP_SUBEVENT_STREAM_STARTED, CID, 0, SEID);
    CHECK(audio_playing());
    for (int i = 0; i < 125; i++) { // two seconds, a packet every 16 ms
        sound(number++);
        plays(16);
    }
    CHECK(seen.sent >= 119 && seen.sent <= 123);
    CHECK(seen.stamp == (uint32_t)(seen.sent - 1) * 6 * 128);
    CHECK(seen.status.state == AUDIO_QUEUE_PLAYING && seen.status.empty == 0);
    CHECK(seen.statuses >= 2);

    // The radio is busy: nothing is lost.
    int before = seen.sent;
    seen.full  = true;
    plays(30);
    CHECK(seen.sent == before);
    seen.full = false;
    plays(2);
    CHECK(seen.sent == before + 2);
}

static void without_sound_the_radio_rests(void)
{
    setup();
    opens();
    audio_play(true, KEEP);
    sound(0);
    A2DP(A2DP_SUBEVENT_STREAM_STARTED, CID, 0, SEID);
    for (uint16_t n = 1; n < 5; n++) {
        sound(n);
    }
    plays(6000);
    CHECK(seen.pauses == 1);
    A2DP(A2DP_SUBEVENT_STREAM_SUSPENDED, CID, 0, SEID);
    CHECK(!audio_playing());
    sound(5);
    CHECK(seen.starts == 2);
    audio_play(false, 0);
    A2DP(A2DP_SUBEVENT_STREAM_STARTED, CID, 0, SEID); // the start crossed the stop
    CHECK(seen.pauses == 2);
}

static void its_buttons_and_volume(void)
{
    setup();
    opens();
    AVRCP(on_target, AVRCP_SUBEVENT_OPERATION, AVRCP_CID, 0, AVRCP_OPERATION_ID_PAUSE, 1, 0);
    AVRCP(on_target, AVRCP_SUBEVENT_OPERATION, AVRCP_CID, 0, AVRCP_OPERATION_ID_PAUSE, 0, 0);
    AVRCP(on_target, AVRCP_SUBEVENT_OPERATION, AVRCP_CID, 0, AVRCP_OPERATION_ID_FORWARD, 1, 0);
    CHECK(seen.report_count == 4);
    CHECK(seen.reports[0] == 0x01 && seen.reports[1] == 0 && seen.reports[2] == 0x02);
    AVRCP(on_controller, AVRCP_SUBEVENT_NOTIFICATION_VOLUME_CHANGED, AVRCP_CID, 0, 0, 90);
    CHECK(seen.told_volume == 90);
    audio_set_volume(40);
    tunnel_audio_format_t format;
    CHECK(seen.volume == 40 && audio_format(&format) && format.volume == 40);
}

static void a_second_one_is_turned_away(void)
{
    setup();
    opens();
    CHECK(!audio_refuses(OTHERS));
    signals(OTHER_CID, OTHERS, 0);
    CHECK(seen.drops == 1 && audio_refuses(OTHERS) && !audio_refuses(HEADPHONES));
    CHECK(audio_connect(OTHERS) != 0);
    audio_link_gone(OTHERS);
    CHECK(seen.downs == 0);
    audio_link_gone(HEADPHONES);
    CHECK(seen.downs == 1 && !audio_refuses(OTHERS));
}

static void one_that_doesnt_ask_for_sound_is_asked(void)
{
    setup();
    audio_link_ready(HEADPHONES);
    plays(5000);
    CHECK(seen.connects == 1);
    setup();
    audio_link_ready(HEADPHONES);
    opens();
    plays(5000);
    CHECK(seen.connects == 0);
    setup();
    audio_link_ready(HEADPHONES);
    audio_link_gone(HEADPHONES);
    plays(5000);
    CHECK(seen.connects == 0 && !fake_timer_added_twice());
}

static int let_in(bd_addr_t address, hci_link_type_t type)
{
    (void)address, (void)type;
    return 1;
}

static void sound_goes_first_while_it_plays(void)
{
    setup();
    gap_register_classic_connection_filter(&let_in);
    CHECK(fake_classic_comes_in(HEADPHONES) != HCI_CON_HANDLE_INVALID);
    opens();
    audio_play(true, KEEP);
    sound(0);
    CHECK(fake_sound_first() == 0);
    A2DP(A2DP_SUBEVENT_STREAM_STARTED, CID, 0, SEID);
    CHECK(fake_sound_first() == 1);
    A2DP(A2DP_SUBEVENT_STREAM_SUSPENDED, CID, 0, SEID);
    CHECK(fake_sound_first() == 0);
}

static void those_listened_for_are_reported(void)
{
    setup();
    uint8_t list[] = {2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    memcpy(&list[1], HEADPHONES, 6);
    memcpy(&list[8], OTHERS, 6);
    CHECK(audio_watch_set(list, sizeof list));
    audio_on_advert(HEADPHONES, true, -61, NULL, 0);
    CHECK(seen.heards == 1 && memcmp(seen.heard, HEADPHONES, 6) == 0);
    CHECK(seen.heard_rssi == -61 && !seen.heard_taken);
    opens();
    plays(AUDIO_WATCH_EVERY_MS);
    audio_on_advert(HEADPHONES, true, -61, NULL, 0);
    CHECK(seen.heards == 1); // they're here
    audio_on_advert(OTHERS, true, -70, NULL, 0);
    CHECK(seen.heards == 2 && seen.heard_taken);
}

static void one_wanted_here_is_called(void)
{
    setup();
    audio_call(OTHERS);
    CHECK(seen.connects == 0); // not paired here
    seen.pairing = true;
    audio_call(HEADPHONES);
    CHECK(seen.connects == 0);
    seen.pairing = false;
    audio_call(HEADPHONES);
    audio_call(HEADPHONES);
    CHECK(seen.connects == 1);
    plays(6000);
    CHECK(seen.cancels == 1); // no answer: the radio is free again
    signals(CID, HEADPHONES, 0x04);
    CHECK(seen.downs == 1);
    audio_call(HEADPHONES);
    opens();
    plays(6000);
    CHECK(seen.connects == 2 && seen.cancels == 1 && !fake_timer_added_twice());
}

static void the_good_sound_waits_while_the_microphone_is_open(void)
{
    setup();
    opens();
    audio_play(true, KEEP);
    sound(0);
    A2DP(A2DP_SUBEVENT_STREAM_STARTED, CID, 0, SEID);
    uint8_t address[6];
    CHECK(audio_address(address) && memcmp(address, HEADPHONES, 6) == 0);
    audio_voice(true);
    CHECK(seen.pauses == 1);
    A2DP(A2DP_SUBEVENT_STREAM_SUSPENDED, CID, 0, SEID);
    sound(1);
    plays(2500);
    CHECK(seen.starts == 1 && seen.sent == 0);
    audio_voice(false);
    sound(0); // numbered anew
    CHECK(seen.starts == 2);
}

static void one_without_a_stream_ends_the_pairing(void)
{
    setup();
    CHECK(audio_connect(HEADPHONES) == 0);
    signals(CID, HEADPHONES, 0x66);
    CHECK(seen.failures == 1 && seen.drops == 1);
    CHECK(audio_connect(OTHERS) == 0); // and another can come
    audio_link_gone(OTHERS);
}

int main(void)
{
    RUN_TEST(it_is_announced_once_its_stream_is_open);
    RUN_TEST(sound_goes_out_at_its_pace);
    RUN_TEST(without_sound_the_radio_rests);
    RUN_TEST(sound_goes_first_while_it_plays);
    RUN_TEST(its_buttons_and_volume);
    RUN_TEST(a_second_one_is_turned_away);
    RUN_TEST(one_that_doesnt_ask_for_sound_is_asked);
    RUN_TEST(one_without_a_stream_ends_the_pairing);
    RUN_TEST(those_listened_for_are_reported);
    RUN_TEST(one_wanted_here_is_called);
    RUN_TEST(the_good_sound_waits_while_the_microphone_is_open);
    return test_harness_summary();
}
