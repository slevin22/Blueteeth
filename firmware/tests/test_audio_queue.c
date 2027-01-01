/*
 * Unit tests for audio_queue: sound goes out at its own pace, loss and
 * lateness leave the rest on time, and two clocks that differ stay together.
 */

// =============================================================================
// Includes
// =============================================================================

#include <string.h>

#include "audio_queue.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

enum {
    RATE     = 48000,
    SAMPLES  = 128, // 16 blocks of 8 subbands
    FRAMES   = 6,   // 16 ms a packet
    PACKET   = 16000,
    KEEP     = 64,
    FRAME_LN = 4,
};

static audio_queue_t queue;

static void start(void)
{
    audio_queue_init(&queue, RATE, SAMPLES);
    audio_queue_play(&queue, true, KEEP);
}

static void put(uint16_t number)
{
    uint8_t data[FRAMES * FRAME_LN];
    memset(data, (uint8_t)number, sizeof data);
    audio_queue_put(&queue, number, FRAMES, data, sizeof data);
}

// The number of the packet sent at `now`, or -1.
static int send(uint32_t now)
{
    const audio_packet_t *packet = audio_queue_due(&queue, now);
    if (packet == NULL) {
        return -1;
    }
    int number = packet->number;
    CHECK(packet->data[0] == FRAMES && packet->data[1] == (uint8_t)number);
    CHECK(packet->length == AUDIO_QUEUE_HEADER + FRAMES * FRAME_LN);
    audio_queue_sent(&queue);
    return number;
}

// =============================================================================
// Tests
// =============================================================================

static void it_fills_then_keeps_the_pace(void)
{
    start();
    uint32_t now = UINT32_MAX - 20000; // the clock wraps round on the way
    put(1);
    put(2);
    put(3);
    CHECK(send(now) == -1 && queue.state == AUDIO_QUEUE_FILLING);
    put(4);
    CHECK(audio_queue_waiting_ms(&queue) == 64);
    CHECK(send(now) == 1 && queue.state == AUDIO_QUEUE_PLAYING);
    CHECK(send(now) == -1);
    CHECK(send(now + PACKET - 500) == -1);
    uint32_t wait = audio_queue_wait_us(&queue, now, 1000000);
    CHECK(wait >= PACKET && wait <= PACKET + PACKET / 128);
    CHECK(send(now + wait) == 2);
    CHECK(send(now + 2 * PACKET + 500) == 3);
}

static void a_missing_packet_leaves_its_time(void)
{
    start();
    for (uint16_t n = 1; n <= 7; n++) {
        if (n != 3) {
            put(n);
        }
    }
    CHECK(queue.missing == 1);
    CHECK(send(0) == 1);
    CHECK(send(PACKET + 300) == 2);
    uint32_t clock = queue.clock;
    CHECK(clock == 3 * FRAMES * SAMPLES); // the missing one's time is counted
    CHECK(send(2 * PACKET + 600) == -1);
    CHECK(send(3 * PACKET + 900) == 4);
    put(3); // it came after all
    CHECK(queue.late == 1);
}

static void a_late_one_plays_if_the_headphones_still_have_sound(void)
{
    start();
    for (uint16_t n = 1; n <= 4; n++) {
        put(n);
    }
    for (int n = 0; n < 4; n++) {
        CHECK(send((uint32_t)n * (PACKET + 200)) == n + 1);
    }
    uint32_t due = 4 * (PACKET + 200);
    CHECK(send(due + 50000) == -1 && queue.state == AUDIO_QUEUE_PLAYING);
    put(5);
    put(6);
    put(7);
    // All that should have gone by now goes at once.
    CHECK(send(due + 50000) == 5 && send(due + 50000) == 6 && send(due + 50000) == 7);
    CHECK(queue.empty == 0);
    CHECK(send(due + 400000) == -1);
    CHECK(queue.empty == 1 && queue.state == AUDIO_QUEUE_FILLING);
    for (uint16_t n = 8; n <= 11; n++) {
        put(n);
    }
    CHECK(send(due + 410000) == 8);
}

static void too_much_drops_the_oldest(void)
{
    start();
    for (uint16_t n = 1; n <= AUDIO_QUEUE_PACKETS + 2; n++) {
        put(n);
    }
    CHECK(queue.count == AUDIO_QUEUE_PACKETS && queue.late == 2);
    CHECK(send(0) == 3);
}

static void stopped_it_takes_nothing_and_forgets(void)
{
    start();
    put(1);
    audio_queue_play(&queue, false, 0);
    put(2);
    CHECK(queue.count == 0 && audio_queue_waiting_ms(&queue) == 0 && send(0) == -1);
    audio_queue_play(&queue, true, 10);
    put(900); // any number starts it
    CHECK(queue.missing == 0 && send(0) == 900);
}

// An hour with the service's clock 100 parts in a million fast, then slow.
static void clocks_that_differ_stay_together(void)
{
    for (int fast = -1; fast <= 1; fast += 2) {
        start();
        double   step   = PACKET * (1.0 - fast * 100e-6);
        double   next   = 0;
        uint16_t number = 0;
        for (uint32_t ms = 0; ms < 3600000; ms++) {
            uint32_t now = ms * 1000;
            while (next <= (double)ms * 1000) {
                put(number++);
                next += step;
            }
            while (send(now) >= 0) {
            }
            if (ms > 60000 && ms % 1000 == 0) {
                uint16_t waits = audio_queue_waiting_ms(&queue);
                CHECK(waits > KEEP - 25 && waits < KEEP + 25);
            }
        }
        CHECK(queue.empty == 0 && queue.late == 0 && queue.missing == 0);
    }
}

int main(void)
{
    RUN_TEST(it_fills_then_keeps_the_pace);
    RUN_TEST(a_missing_packet_leaves_its_time);
    RUN_TEST(a_late_one_plays_if_the_headphones_still_have_sound);
    RUN_TEST(too_much_drops_the_oldest);
    RUN_TEST(stopped_it_takes_nothing_and_forgets);
    RUN_TEST(clocks_that_differ_stay_together);
    return test_harness_summary();
}
