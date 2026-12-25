// pc_hearing.c: what the PC's adapter hears, counted per number of connected devices.
#include <string.h>

#include "pc_hearing.h"
#include "test_harness.h"

static void advert(uint8_t sender, uint8_t type, bool behind, uint32_t now)
{
    uint8_t event[14] = {0x3E, 12, 0x02, 1, type, 0, sender, 2, 3, 4, 5, 6, 0, 0xC0};
    pc_hearing_event(event, sizeof event, behind, now);
}

// What the window's Radio page gets. service/src/tunnel/message.rs tests the same bytes.
static void test_live(void)
{
    pc_hearing_live_t live;
    advert(1, 0, false, 5000);
    pc_hearing_live(5000, &live); // whatever was before
    const uint8_t setup[]  = {0x0B, 0x20, 7, 1, 0x60, 0, 0x30, 0, 0, 0};
    const uint8_t enable[] = {0x0C, 0x20, 2, 1, 0};
    const uint8_t stop[]   = {0x0C, 0x20, 2, 0, 0};
    pc_hearing_command(setup, sizeof setup);
    pc_hearing_command(enable, sizeof enable);
    advert(1, 0, false, 5100);
    advert(2, 0, true, 5400);
    advert(1, 0, false, 5900);
    pc_hearing_command(stop, sizeof stop); // it did listen in this period
    const uint8_t mine[]  = {0x40, 0x20}; // connection 0x040, and flags
    const uint8_t other[] = {0x41, 0x20};
    pc_hearing_packet(false, mine, 20);
    pc_hearing_packet(false, other, 99);
    pc_hearing_packet(false, mine, 30);
    pc_hearing_packet(true, mine, 300);
    pc_hearing_live(6000, &live);
    const pc_hearing_link_t link = {.dev = 2, .map_kind = 1, .interval = 6, .handle = 0x40, .map = {0xFF, 0x01, 0xFE, 0xFF, 0x1F}};
    const uint8_t           expected[] = {1,  0xE8, 3, 0x60, 0, 0x30, 0, 3, 0, 2, 0, 0xF4, 1, 3, 0, 1, 0, 1, 2, 1,
                                          6,  0,    2, 0,    1, 0,    50, 0, 0x2C, 1, 0xFF, 0x01, 0xFE, 0xFF, 0x1F, 0,
                                          0,  0,    0, 0};
    uint8_t out[sizeof expected];
    CHECK(pc_hearing_encode(&live, &link, 1, out, sizeof out) == sizeof expected);
    CHECK(memcmp(out, expected, sizeof expected) == 0);
    CHECK(pc_hearing_encode(&live, &link, 1, out, sizeof out - 1) == 0);
    // Nothing since, and the silence goes on.
    pc_hearing_live(7000, &live);
    CHECK(!live.listening && live.adverts == 0 && live.traffic_count == 0 && live.silence_ms == 1100);
}

int main(void)
{
    test_live();
    char text[200] = "";
    advert(1, 0, false, 0); // before the first period: not counted
    CHECK(!pc_hearing_tick(2, 1000, text, sizeof text));
    // 10 a second for 40 s from two senders, every tenth behind another event, with one silence of 700 ms.
    for (uint32_t i = 0; i < 400; i++) {
        uint32_t now = 1000 + i * 100 + (i >= 200 ? 600 : 0);
        advert((uint8_t)(i % 2), 0, i % 10 == 0, now);
        advert(9, 4, false, now); // an answer to our scan request
        CHECK(!pc_hearing_tick(2, now, text, sizeof text));
    }
    // One more device: the period of two is over.
    CHECK(pc_hearing_tick(3, 41500, text, sizeof text));
    CHECK(strcmp(text, "hearing, 2 connected: 9.8 adverts a second from about 2 devices in 40 s, longest silence "
                       "700 ms; 40 of 400 came right behind another event") == 0);
    // Gone again after 5 s: too short to say anything.
    CHECK(!pc_hearing_tick(2, 46500, text, sizeof text));
    // Nothing heard for the whole ten minutes, across the clock's wrap.
    pc_hearing_restart();
    uint32_t start = UINT32_MAX - 1000;
    CHECK(!pc_hearing_tick(0, start, text, sizeof text));
    CHECK(!pc_hearing_tick(0, start + 599999, text, sizeof text));
    CHECK(pc_hearing_tick(0, start + 600000, text, sizeof text));
    CHECK(strncmp(text, "hearing, 0 connected: 0.0 adverts", 33) == 0);
    // Cut short or something else: ignored.
    uint8_t cut[4] = {0x3E, 12, 0x02, 1};
    pc_hearing_event(cut, sizeof cut, false, start);
    return test_harness_summary();
}
