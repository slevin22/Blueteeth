// pc_hearing.c: what the PC's adapter hears, counted per number of connected devices.
#include <string.h>

#include "pc_hearing.h"
#include "test_harness.h"

static void advert(uint8_t sender, uint8_t type, bool behind, uint32_t now)
{
    uint8_t event[14] = {0x3E, 12, 0x02, 1, type, 0, sender, 2, 3, 4, 5, 6, 0, 0xC0};
    pc_hearing_event(event, sizeof event, behind, now);
}

int main(void)
{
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
