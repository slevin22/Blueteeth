// How much advertising the adapter hears. See pc_hearing.h.

// =============================================================================
// Includes
// =============================================================================

#include "pc_hearing.h"

#include <stdio.h>
#include <string.h>

#include "radio_counts.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    PC_HEARING_PERIOD_MS = 10 * 60 * 1000,
    PC_HEARING_LEAST_MS  = 30 * 1000,
    PC_HEARING_SEEN_BITS = 4096, // senders are counted by a bit each: two may share one, so it is "about"
};

static struct {
    bool     running;
    int      connected;
    uint32_t began;
    uint32_t last;    // when the last advert came
    uint32_t silence; // the longest time without one, ms
    uint32_t adverts;
    uint32_t behind;  // of those, how many came after another event in the same read
    uint32_t senders;
    uint8_t  seen[PC_HEARING_SEEN_BITS / 8];
} pc_hearing;

// =============================================================================
// Helpers
// =============================================================================

static void pc_hearing_begin(int connected, uint32_t now_ms)
{
    memset(&pc_hearing, 0, sizeof pc_hearing);
    pc_hearing.running   = true;
    pc_hearing.connected = connected;
    pc_hearing.began     = now_ms;
    pc_hearing.last      = now_ms;
}

static void pc_hearing_note_silence(uint32_t now_ms)
{
    uint32_t silence = now_ms - pc_hearing.last;
    if (silence > pc_hearing.silence) {
        pc_hearing.silence = silence;
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_hearing_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms)
{
    const uint8_t *address = pc_hearing.running ? radio_counts_advert(event, length) : NULL;
    if (address == NULL) {
        return;
    }
    pc_hearing_note_silence(now_ms);
    pc_hearing.last = now_ms;
    pc_hearing.adverts++;
    if (behind) {
        pc_hearing.behind++;
    }
    if (radio_counts_new_sender(pc_hearing.seen, PC_HEARING_SEEN_BITS, address)) {
        pc_hearing.senders++;
    }
}

bool pc_hearing_tick(int connected, uint32_t now_ms, char *text, size_t text_size)
{
    if (!pc_hearing.running) {
        pc_hearing_begin(connected, now_ms);
        return false;
    }
    uint32_t length = now_ms - pc_hearing.began;
    if (connected == pc_hearing.connected && length < PC_HEARING_PERIOD_MS) {
        return false;
    }
    bool say = length >= PC_HEARING_LEAST_MS;
    if (say) {
        pc_hearing_note_silence(now_ms);
        uint32_t tenths = (uint32_t)((uint64_t)pc_hearing.adverts * 10000 / length);
        snprintf(text, text_size,
                 "hearing, %d connected: %lu.%lu adverts a second from about %lu devices in %lu s, longest silence "
                 "%lu ms; %lu of %lu came right behind another event",
                 pc_hearing.connected, (unsigned long)(tenths / 10), (unsigned long)(tenths % 10),
                 (unsigned long)pc_hearing.senders, (unsigned long)(length / 1000), (unsigned long)pc_hearing.silence,
                 (unsigned long)pc_hearing.behind, (unsigned long)pc_hearing.adverts);
    }
    pc_hearing_begin(connected, now_ms);
    return say;
}

void pc_hearing_restart(void)
{
    pc_hearing.running = false;
}
