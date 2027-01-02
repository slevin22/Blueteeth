// Tests of audio_watch: which headphones an LE advert is from.

// =============================================================================
// Includes
// =============================================================================

#include "audio_watch.h"

#include <string.h>

#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

static const uint8_t SONY[6]   = {0x02, 0, 0, 0, 0, 0x11};
static const uint8_t JBL[6]    = {0x02, 0, 0, 0, 0, 0x22};
static const uint8_t RANDOM[6] = {0x4A, 1, 2, 3, 4, 5};

enum { WHOLE = 0x09, SHORT = 0x08 };

static uint32_t now = 0xFFFFF000u; // it wraps round on the way
static uint8_t  which[AUDIO_WATCH_MOST];

static size_t add(uint8_t *list, size_t at, const uint8_t address[6], const char *name)
{
    memcpy(&list[at], address, 6);
    list[at + 6] = (uint8_t)strlen(name);
    memcpy(&list[at + 7], name, strlen(name));
    return at + 7 + strlen(name);
}

static void watch(const char *sony, const char *jbl)
{
    uint8_t list[128] = {2};
    size_t  length    = add(list, add(list, 1, SONY, sony), JBL, jbl);
    CHECK(audio_watch_set(list, length));
}

// How many an advert with this name may be from, a while after the last.
static size_t named(uint8_t type, const char *name)
{
    uint8_t advert[40] = {2, 0x01, 0x06}; // flags first
    advert[3]          = (uint8_t)(strlen(name) + 1);
    advert[4]          = type;
    memcpy(&advert[5], name, strlen(name));
    now += AUDIO_WATCH_EVERY_MS;
    return audio_watch_heard(RANDOM, false, advert, 5 + strlen(name), now, which);
}

// =============================================================================
// Tests
// =============================================================================

static void known_by_name(void)
{
    watch("WH-1000XM5", "JBL Flip 6");
    CHECK(named(WHOLE, "LE_WH-1000XM5") == 1 && memcmp(audio_watch_address(which[0]), SONY, 6) == 0);
    CHECK(named(WHOLE, "wh-1000xm5") == 1);
    CHECK(named(WHOLE, "JBL Flip 6 BLE") == 1 && memcmp(audio_watch_address(which[0]), JBL, 6) == 0);
    CHECK(named(WHOLE, "JBL Flip 6-LE") == 1);
    CHECK(named(WHOLE, "WH-1000XM4") == 0);
    CHECK(named(WHOLE, "WH-1000XM") == 0); // all of another's name
    CHECK(named(SHORT, "WH-1000XM") == 1);
    CHECK(named(SHORT, "WH-10") == 0);
    CHECK(named(WHOLE, "") == 0);
    CHECK(named(WHOLE, "LE_") == 0);
}

static void two_of_a_name_are_both_reported(void)
{
    watch("WH-1000XM5", "WH-1000XM5");
    CHECK(named(WHOLE, "LE_WH-1000XM5") == 2);
}

static void known_by_address(void)
{
    watch("", "");
    now += AUDIO_WATCH_EVERY_MS;
    CHECK(audio_watch_heard(JBL, false, NULL, 0, now, which) == 0); // a random one that looks alike
    CHECK(audio_watch_heard(JBL, true, NULL, 0, now, which) == 1 && which[0] == 1);
    CHECK(audio_watch_heard(JBL, true, NULL, 0, now + AUDIO_WATCH_EVERY_MS - 1, which) == 0);
    CHECK(audio_watch_heard(JBL, true, NULL, 0, now + AUDIO_WATCH_EVERY_MS, which) == 1);
}

static void bad_adverts_and_lists_are_harmless(void)
{
    watch("WH-1000XM5", "JBL Flip 6");
    const uint8_t cut[] = {11, WHOLE, 'W', 'H'};
    CHECK(audio_watch_heard(RANDOM, false, cut, sizeof cut, now, which) == 0);
    const uint8_t zero[] = {0, 0, 0};
    CHECK(audio_watch_heard(RANDOM, false, zero, sizeof zero, now, which) == 0);
    CHECK(audio_watch_heard(RANDOM, false, cut, 1, now, which) == 0);

    uint8_t list[16] = {1};
    size_t  length   = add(list, 1, SONY, "WH");
    CHECK(!audio_watch_set(list, 0));
    for (size_t i = 1; i < length; i++) {
        CHECK(!audio_watch_set(list, i));
    }
    const uint8_t many[] = {AUDIO_WATCH_MOST + 1};
    CHECK(!audio_watch_set(many, sizeof many));
    CHECK(named(WHOLE, "WH-1000XM5") == 1); // the good list stayed
    const uint8_t none[] = {0};
    CHECK(audio_watch_set(none, sizeof none) && named(WHOLE, "WH-1000XM5") == 0);
}

int main(void)
{
    RUN_TEST(known_by_name);
    RUN_TEST(two_of_a_name_are_both_reported);
    RUN_TEST(known_by_address);
    RUN_TEST(bad_adverts_and_lists_are_harmless);
    return test_harness_summary();
}
