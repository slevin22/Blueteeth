/*
 * Unit tests for input_queue (protocol/tunnel.md §22): the batches against the
 * shared vector, the road from the link to UDP and back, what gives way when
 * the queue is full, and a whole session over a network that loses, delays,
 * repeats and reorders, where every report must arrive once and in order.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "input_queue.h"
#include "test_harness.h"

// =============================================================================
// Helpers
// =============================================================================

static input_queue_t queue;
static uint8_t       batch[INPUT_BATCH_MAX];
static size_t        batch_length;

// Asks, writes and says it was sent, as net_link.c does.
static input_send_t step(bool link_free, uint32_t now)
{
    input_send_t send = input_queue_next(&queue, link_free, now, &batch_length);
    if (send != INPUT_SEND_NOTHING) {
        memset(batch, 0xEE, sizeof batch);
        input_queue_encode(&queue, send, batch);
        input_queue_sent(&queue, send, now);
    }
    return send;
}

static bool add(uint8_t dev, bool replaces, const char *report, uint32_t now)
{
    return input_queue_add(&queue, dev, 1, replaces, now, (const uint8_t *)report,
                           (uint16_t)strlen(report), now);
}

static uint32_t u32_at(const uint8_t *in)
{
    return in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16) | ((uint32_t)in[3] << 24);
}

// The reports in the last batch, joined with commas.
static const char *reports(void)
{
    static char text[2 * INPUT_BATCH_MAX];
    size_t      used = 0;
    text[0]          = 0;
    for (size_t at = INPUT_BATCH_FIXED; at < batch_length;) {
        size_t length = batch[at + 8] | ((size_t)batch[at + 9] << 8);
        used += (size_t)snprintf(&text[used], sizeof text - used, "%s%.*s", used > 0 ? "," : "",
                                 (int)length, (const char *)&batch[at + INPUT_ENTRY_FIXED]);
        at += INPUT_ENTRY_FIXED + length;
    }
    return text;
}

// `number` as nine digits, without an end.
static void number_into(char *out, int number)
{
    char digits[16];
    snprintf(digits, sizeof digits, "%09d", number);
    memcpy(out, digits, 9);
}

// A queue on the UDP road, everything so far confirmed.
static void start_on_udp(uint32_t now)
{
    input_queue_init(&queue, true, now);
    CHECK(step(true, now) == INPUT_SEND_LINK); // the marker
    CHECK(step(true, now) == INPUT_SEND_UDP);  // a probe
    input_queue_confirmed(&queue, 1, now);
    CHECK(queue.road == INPUT_ROAD_UDP);
}

// =============================================================================
// Tests
// =============================================================================

static void test_batch_matches_the_vector(void)
{
    FILE *file = fopen(INPUT_VECTORS_PATH, "r");
    CHECK(file != NULL);
    if (file == NULL) {
        return;
    }
    char line[512];
    char hex[512] = "";
    while (fgets(line, sizeof line, file) != NULL) {
        sscanf(line, "batch %511s", hex);
    }
    fclose(file);
    CHECK(strlen(hex) == 2 * (INPUT_BATCH_FIXED + 2 * INPUT_ENTRY_FIXED + 4));

    input_queue_init(&queue, false, 0);
    queue.last    = 0x01020301;
    queue.written = 0x01020301;
    CHECK(input_queue_add(&queue, 1, 7, true, 0x11223344, (const uint8_t[]){1, 2, 3}, 3, 0));
    queue.last++; // a number let go of
    CHECK(input_queue_add(&queue, 0, 255, true, 0x11223355, (const uint8_t[]){0xAA}, 1, 0));
    CHECK(step(true, 0) == INPUT_SEND_LINK);
    CHECK(batch_length == strlen(hex) / 2);
    for (size_t i = 0; i < batch_length; i++) {
        unsigned byte = 0;
        sscanf(&hex[2 * i], "%2x", &byte);
        CHECK(batch[i] == byte);
    }
}

static void test_without_udp_each_report_goes_once_over_the_link(void)
{
    input_queue_init(&queue, false, 0);
    CHECK(step(true, 0) == INPUT_SEND_LINK); // the marker: no reports
    CHECK(batch_length == INPUT_BATCH_FIXED && u32_at(batch) == 1);
    CHECK(step(true, 0) == INPUT_SEND_NOTHING);
    CHECK(input_queue_due(&queue, 0) == INPUT_NEVER_MS);
    add(0, true, "a", 1);
    CHECK(step(true, 1) == INPUT_SEND_LINK);
    CHECK(strcmp(reports(), "a") == 0 && u32_at(batch) == 2);
    // The link is backed up: they wait, then go together.
    add(0, false, "b", 2);
    CHECK(step(false, 2) == INPUT_SEND_NOTHING);
    add(0, false, "c", 3);
    CHECK(step(true, 3) == INPUT_SEND_LINK);
    CHECK(strcmp(reports(), "b,c") == 0);
    CHECK(queue.used == 0);
}

static void test_a_probe_never_lets_go_of_what_is_on_the_link(void)
{
    input_queue_init(&queue, true, 0);
    add(0, true, "a", 0);
    CHECK(step(true, 0) == INPUT_SEND_LINK);
    CHECK(step(true, 0) == INPUT_SEND_UDP);
    CHECK(batch_length == INPUT_BATCH_FIXED && u32_at(batch) == 0);
}

static void test_udp_repeats_what_isnt_confirmed(void)
{
    start_on_udp(0);
    add(0, true, "a", 10);
    CHECK(step(true, 10) == INPUT_SEND_UDP && strcmp(reports(), "a") == 0);
    add(0, true, "b", 18);
    CHECK(step(true, 18) == INPUT_SEND_UDP && strcmp(reports(), "a,b") == 0);
    CHECK(step(true, 18) == INPUT_SEND_NOTHING);
    input_queue_confirmed(&queue, 2, 20); // "a"
    add(0, true, "c", 26);
    CHECK(step(true, 26) == INPUT_SEND_UDP && strcmp(reports(), "b,c") == 0);
    // Nothing more to send: the last ones go again until confirmed.
    CHECK(input_queue_due(&queue, 26) == 20);
    CHECK(step(true, 45) == INPUT_SEND_NOTHING);
    CHECK(step(true, 46) == INPUT_SEND_UDP && strcmp(reports(), "b,c") == 0);
    CHECK(input_queue_due(&queue, 46) == 40);
    input_queue_confirmed(&queue, 4, 50);
    CHECK(queue.used == 0 && input_queue_due(&queue, 50) == INPUT_NEVER_MS);
    // An old confirmation, late, and one for a number never given out.
    input_queue_confirmed(&queue, 2, 51);
    input_queue_confirmed(&queue, 999, 51);
    CHECK(queue.confirmed == 4);
}

static void test_blocked_udp_is_left_alone_for_longer_and_longer(void)
{
    input_queue_init(&queue, true, 0);
    CHECK(step(true, 0) == INPUT_SEND_LINK);
    int      probes = 0;
    uint32_t last   = 0;
    uint32_t gap    = 0;
    for (uint32_t now = 0; now < 200000; now += 10) {
        if (step(true, now) == INPUT_SEND_UDP) {
            probes++;
            gap  = now - last > gap ? now - last : gap;
            last = now;
        }
        CHECK(queue.road == INPUT_ROAD_LINK);
    }
    CHECK(probes >= 9 && probes <= 24); // 3 at a time: 0, 2, 6, 14, 30, 62, 122, 182 s
    CHECK(gap <= 61000);
}

static void test_udp_going_quiet_moves_everything_to_the_link(void)
{
    start_on_udp(0);
    add(0, false, "a", 100);
    step(true, 100);
    add(0, false, "b", 110);
    step(true, 110);
    for (uint32_t now = 120; now < 1600; now += 10) {
        input_queue_check(&queue, now);
        CHECK(queue.road == INPUT_ROAD_UDP);
        CHECK(step(true, now) != INPUT_SEND_LINK);
    }
    input_queue_check(&queue, 1600);
    CHECK(queue.road == INPUT_ROAD_LINK);
    CHECK(step(true, 1600) == INPUT_SEND_LINK && strcmp(reports(), "a,b") == 0);
    CHECK(queue.used == 0);
    // Quiet with nothing owed is only a device at rest.
    start_on_udp(2000);
    input_queue_check(&queue, 900000);
    CHECK(queue.road == INPUT_ROAD_UDP);
}

static void test_unanswered_datagrams_hold_new_ones_back(void)
{
    start_on_udp(0);
    uint32_t now  = 100;
    int      sent = 0;
    for (; now < 1100; now++) { // a report every 8 ms, no answers
        if (now % 8 == 0) {
            add(0, true, "state", now);
        }
        sent += step(true, now) == INPUT_SEND_UDP;
    }
    CHECK(sent >= 15 && sent <= 25); // 6, then every 20, 40 and 80 ms: not 125
    // An answer, and what waited goes at once.
    add(0, true, "newest", now);
    CHECK(step(true, now) == INPUT_SEND_NOTHING);
    CHECK(input_queue_due(&queue, now) > 0);
    input_queue_confirmed(&queue, queue.flying[INPUT_FLYING_MOST - 1].last, now);
    CHECK(input_queue_due(&queue, now) == 0);
    CHECK(step(true, now) == INPUT_SEND_UDP);
    CHECK(strstr(reports(), "newest") != NULL);
}

// A radio that carries 25 bytes a millisecond stops for 400 ms with a
// controller playing: once it's back, input must catch up soon, rather than
// each datagram's size keep the queue full, letting go of reports for good.
static void test_a_slow_radio_catches_up_after_a_stop(void)
{
    enum { BYTES_A_MS = 25, WAITING_MOST = 16, STOP = 5000, STOPPED = 400, LENGTH = 10000 };
    static struct {
        uint32_t last;
        size_t   length;
    } radio[WAITING_MOST];
    int      waiting = 0, credit = 0;
    uint32_t answer = 0, answer_at = 0, let_go = 0, full_until = 0;
    start_on_udp(0);
    for (uint32_t now = 1; now < LENGTH; now++) {
        if (now % 8 == 0) {
            add(0, true, "a controller's state", now);
        }
        input_queue_check(&queue, now);
        CHECK(queue.road == INPUT_ROAD_UDP);
        while (step(true, now) == INPUT_SEND_UDP) {
            if (waiting < WAITING_MOST) { // else there's no room: it's lost
                radio[waiting].last     = u32_at(batch);
                radio[waiting++].length = batch_length + 60;
            }
        }
        bool stopped = now >= STOP && now < STOP + STOPPED;
        credit       = stopped || waiting == 0 ? 0 : credit + BYTES_A_MS;
        if (waiting > 0 && credit >= (int)radio[0].length) {
            credit -= (int)radio[0].length;
            answer    = radio[0].last;
            answer_at = now + 5;
            waiting--;
            memmove(&radio[0], &radio[1], (size_t)waiting * sizeof radio[0]);
        }
        if (answer_at == now) {
            input_queue_confirmed(&queue, answer, now);
        }
        if (queue.let_go != let_go) {
            let_go     = queue.let_go;
            full_until = now;
        }
    }
    printf("  letting go of reports until %d ms after the stop\n",
           (int)full_until - STOP - STOPPED);
    CHECK(full_until < STOP + STOPPED + 500);
}

static void test_a_full_queue_keeps_the_newest_state_and_every_movement(void)
{
    char state[60];
    memset(state, 'x', sizeof state - 1);
    state[sizeof state - 1] = 0;
    input_queue_init(&queue, false, 0);
    step(true, 0);
    add(1, false, "m1", 1);
    add(1, false, "m2", 2);
    add(2, true, "Other", 3);
    for (int i = 0; i < 200; i++) {
        number_into(&state[50], i);
        CHECK(add(0, true, state, 10));
    }
    add(1, false, "m3", 20);
    CHECK(queue.used <= sizeof queue.data);
    CHECK(step(true, 21) == INPUT_SEND_LINK);
    CHECK(batch_length <= INPUT_BATCH_MAX);
    CHECK(strncmp(reports(), "m1,m2,Other,x", 13) == 0);
    CHECK(strstr(reports(), "000000199,m3") != NULL);
    CHECK(strstr(reports(), "000000000") == NULL);
    CHECK(queue.let_go > 100);
    // Only what can't be replaced: then the oldest goes.
    for (int i = 0; i < 200; i++) {
        number_into(&state[50], i);
        CHECK(add(1, false, state, 30));
    }
    step(true, 31);
    CHECK(strstr(reports(), "000000199") != NULL);
    // Too large for any batch, and empty.
    static const uint8_t huge[INPUT_QUEUE_SIZE] = {0};
    CHECK(!input_queue_add(&queue, 0, 1, true, 0, huge, sizeof huge, 40));
    CHECK(!input_queue_add(&queue, 0, 1, true, 0, huge, 0, 40));
}

static void test_a_report_with_another_id_or_length_replaces_nothing(void)
{
    char other[400];
    memset(other, 'y', sizeof other - 1);
    other[sizeof other - 1] = 0;
    input_queue_init(&queue, false, 0);
    step(true, 0);
    add(0, true, "1state", 1);
    add(0, true, "2battery", 1);
    add(0, true, "1longer state", 1);
    add(0, true, other, 2);
    add(0, true, other, 3);
    add(0, true, other, 4);
    add(0, true, other, 5); // room only by letting one of these go
    step(true, 6);
    CHECK(strncmp(reports(), "1state,2battery,1longer state,y", 31) == 0);
}

// =============================================================================
// A whole session
// =============================================================================

enum { MOST_IN_FLIGHT = 4000 };

typedef struct {
    bool         used;
    input_send_t road;  // SEND_NOTHING: a confirmation
    uint32_t     at;    // when it arrives
    uint32_t     order; // the link's order
    uint32_t     number;
    size_t       length;
    uint8_t      bytes[INPUT_BATCH_MAX];
} packet_t;

static packet_t flying[MOST_IN_FLIGHT];

static packet_t *fly(void)
{
    for (int i = 0; i < MOST_IN_FLIGHT; i++) {
        if (!flying[i].used) {
            memset(&flying[i], 0, offsetof(packet_t, bytes));
            flying[i].used = true;
            return &flying[i];
        }
    }
    CHECK(!"too many packets in flight");
    exit(1);
}

typedef struct {
    int  loss;    // percent of datagrams, each way
    int  repeat;  // percent sent twice
    int  delay;   // ms, up to
    int  stall;   // every so many ms the link stops for 400 ms; 0 never
    bool blocked; // UDP doesn't get through for the second third
} network_t;

// Runs a session: a mouse's movements (never let go of here) numbered in
// their reports. The service's rules are those of service/core/src/tunnel/input.rs.
static void run(network_t net, unsigned seed)
{
    srand(seed);
    memset(flying, 0, sizeof flying);
    input_queue_init(&queue, true, 0);
    uint32_t done = 0, link_order = 0, link_next = 0, link_busy = 0;
    int      made = 0, got = 0, wrong = 0, missing = 0, worst = 0;
    enum { LENGTH = 30000 };
    static uint32_t made_at[LENGTH];
    for (uint32_t now = 0; now < LENGTH + 5000; now++) {
        bool quiet = net.blocked && now > LENGTH / 3 && now < 2 * LENGTH / 3;
        if (net.stall > 0 && now % (uint32_t)net.stall == 0) {
            link_busy = now + 400;
        }
        if (now < LENGTH && now % 8 == 0) {
            uint8_t report[2] = {(uint8_t)made, (uint8_t)(made >> 8)};
            made_at[made++]   = now;
            input_queue_add(&queue, 0, 1, false, now, report, 2, now);
        }
        input_queue_check(&queue, now);
        input_send_t send;
        while ((send = step(now >= link_busy, now)) != INPUT_SEND_NOTHING) {
            int copies = send == INPUT_SEND_UDP
                             ? (quiet || rand() % 100 < net.loss ? 0 : 1 + (rand() % 100 < net.repeat))
                             : 1;
            for (int c = 0; c < copies; c++) {
                packet_t *p = fly();
                p->road     = send;
                p->length   = batch_length;
                p->order    = send == INPUT_SEND_LINK ? link_order++ : 0;
                p->at       = now + 1 + (uint32_t)(rand() % net.delay);
                memcpy(p->bytes, batch, batch_length);
            }
        }
        for (int i = 0; i < MOST_IN_FLIGHT; i++) {
            packet_t *p = &flying[i];
            if (!p->used || p->at > now) {
                continue;
            }
            if (p->road == INPUT_SEND_NOTHING) {
                input_queue_confirmed(&queue, p->number, now);
                p->used = false;
                continue;
            }
            if (p->road == INPUT_SEND_LINK) {
                if (p->order != link_next) {
                    continue; // TCP keeps the order
                }
                link_next++;
                i = -1; // the next may be here already
            }
            uint32_t last = u32_at(p->bytes);
            for (size_t at = INPUT_BATCH_FIXED; at < p->length;) {
                uint32_t number = last - (p->bytes[at] | ((uint32_t)p->bytes[at + 1] << 8));
                size_t   length = p->bytes[at + 8] | ((size_t)p->bytes[at + 9] << 8);
                if ((int32_t)(number - done) > 0) {
                    int id = p->bytes[at + 10] | (p->bytes[at + 11] << 8);
                    wrong += id < got;
                    missing += id - got;
                    got  = id + 1;
                    done = number;
                    int late = (int)(now - made_at[id]);
                    worst    = late > worst ? late : worst;
                }
                at += INPUT_ENTRY_FIXED + length;
            }
            if ((int32_t)(last - done) > 0) {
                done = last;
            }
            p->used = false;
            if (!quiet && rand() % 100 >= net.loss) {
                packet_t *c = fly();
                c->number   = done;
                c->at       = now + 1 + (uint32_t)(rand() % net.delay);
            }
        }
    }
    printf("  loss %d%%, delay to %d ms%s%s: %d of %d, %d missing, worst %d ms, %lu changes of road\n", net.loss,
           net.delay, net.stall > 0 ? ", link stalls" : "", net.blocked ? ", UDP blocked a while" : "",
           got, made, missing, worst, (unsigned long)queue.moves);
    CHECK(got == made);
    CHECK(wrong == 0); // each once, in order
    // One let go of may have arrived, with its confirmation lost.
    CHECK(missing <= (int)queue.let_go);
    // None is let go of, except when nothing is confirmed for longer than the
    // 0.7 s of this mouse there is room for: UDP that worked is blocked (until
    // that is noticed), or five in six datagrams go without an answer.
    CHECK(missing <= (net.blocked ? 150 : net.loss >= 60 && net.loss < 100 ? 60 : 0));
}

static void test_every_report_arrives_once_and_in_order(void)
{
    const network_t networks[] = {
        {0, 0, 5, 0, false},   {5, 2, 20, 0, false},  {30, 10, 60, 0, false},
        {60, 0, 40, 0, false}, {5, 2, 20, 0, true},   {30, 5, 40, 3000, true},
        {100, 0, 20, 0, false},
    };
    for (size_t i = 0; i < sizeof networks / sizeof networks[0]; i++) {
        for (unsigned seed = 1; seed <= 5; seed++) {
            run(networks[i], seed);
        }
    }
}

// =============================================================================
// Runner
// =============================================================================

int main(void)
{
    RUN_TEST(test_batch_matches_the_vector);
    RUN_TEST(test_without_udp_each_report_goes_once_over_the_link);
    RUN_TEST(test_a_probe_never_lets_go_of_what_is_on_the_link);
    RUN_TEST(test_udp_repeats_what_isnt_confirmed);
    RUN_TEST(test_blocked_udp_is_left_alone_for_longer_and_longer);
    RUN_TEST(test_udp_going_quiet_moves_everything_to_the_link);
    RUN_TEST(test_unanswered_datagrams_hold_new_ones_back);
    RUN_TEST(test_a_slow_radio_catches_up_after_a_stop);
    RUN_TEST(test_a_full_queue_keeps_the_newest_state_and_every_movement);
    RUN_TEST(test_a_report_with_another_id_or_length_replaces_nothing);
    RUN_TEST(test_every_report_arrives_once_and_in_order);
    return test_harness_summary();
}
