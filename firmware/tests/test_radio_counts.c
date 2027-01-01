// radio_counts.c: what a node's radio hears and carries, and the message made of it.
#include <string.h>

#include "radio_counts.h"
#include "test_harness.h"

static void advert(uint8_t sender, bool behind, uint32_t now)
{
    uint8_t event[14] = {0x3E, 12, 0x02, 1, 0, 0, sender, 2, 3, 4, 5, 6, 0, 0xC0};
    radio_counts_event(event, sizeof event, behind, now);
}

// What the window's Radio page gets. service/core/src/tunnel/message.rs tests the same bytes.
int main(void)
{
    radio_counts_t live;
    advert(1, false, 4000); // nobody is looking: not counted
    const radio_counts_scan_t scan = {.listening = false};
    radio_counts_start(5000, &scan);
    const uint8_t setup[]  = {0x0B, 0x20, 7, 1, 0x60, 0, 0x30, 0, 0, 0};
    const uint8_t enable[] = {0x0C, 0x20, 2, 1, 0};
    const uint8_t stop[]   = {0x0C, 0x20, 2, 0, 0};
    radio_counts_command(setup, sizeof setup);
    radio_counts_command(enable, sizeof enable);
    advert(1, false, 5100);
    advert(2, true, 5400);
    advert(1, false, 5900);
    radio_counts_command(stop, sizeof stop); // it did listen in this period
    const uint8_t mine[]  = {0x40, 0x20}; // connection 0x040, and flags
    const uint8_t other[] = {0x41, 0x20};
    radio_counts_acl(false, mine, 20);
    radio_counts_acl(false, other, 99);
    radio_counts_acl(false, mine, 30);
    radio_counts_acl(true, mine, 300);
    radio_counts_take(6000, &live);
    const radio_counts_link_t link = {.dev = 2, .map_kind = 1, .interval = 6, .handle = 0x40, .map = {0xFF, 0x01, 0xFE, 0xFF, 0x1F}};
    const uint8_t           expected[] = {1,  0xE8, 3, 0x60, 0, 0x30, 0, 3, 0, 2, 0, 0xF4, 1, 3, 0, 1, 0, 1, 2, 1,
                                          6,  0,    2, 0,    1, 0,    50, 0, 0x2C, 1, 0xFF, 0x01, 0xFE, 0xFF, 0x1F, 0,
                                          0,  0,    0, 0};
    uint8_t out[sizeof expected];
    CHECK(radio_counts_encode(&live, &link, 1, out, sizeof out) == sizeof expected);
    CHECK(memcmp(out, expected, sizeof expected) == 0);
    CHECK(radio_counts_encode(&live, &link, 1, out, sizeof out - 1) == 0);
    // Nothing since, and the silence goes on.
    radio_counts_take(7000, &live);
    CHECK(!live.scan.listening && live.adverts == 0 && live.traffic_count == 0 && live.silence_ms == 1100);
    // It was listening before anybody looked, and an answer to our own question is no advert.
    const radio_counts_scan_t on = {.listening = true, .interval = 96, .window = 48};
    radio_counts_start(8000, &on);
    uint8_t answer[14] = {0x3E, 12, 0x02, 1, 4, 0, 1, 2, 3, 4, 5, 6, 0, 0xC0};
    radio_counts_event(answer, sizeof answer, false, 8100);
    radio_counts_take(9000, &live);
    CHECK(live.scan.listening && live.scan.window == 48 && live.adverts == 0 && live.events == 1);
    return test_harness_summary();
}
