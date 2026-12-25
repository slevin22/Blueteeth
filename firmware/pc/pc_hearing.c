// How much advertising the adapter hears. See pc_hearing.h.

// =============================================================================
// Includes
// =============================================================================

#include "pc_hearing.h"

#include <stdio.h>
#include <string.h>

// =============================================================================
// Constants and state
// =============================================================================

enum {
    PC_HEARING_PERIOD_MS = 10 * 60 * 1000,
    PC_HEARING_LEAST_MS  = 30 * 1000,
    PC_HEARING_SEEN_BITS = 4096, // senders are counted by a bit each: two may share one, so it is "about"

    // HCI (Core 5.3, Vol 4, Part E, 7.7.65).
    PC_HEARING_LE_META         = 0x3E,
    PC_HEARING_ADVERTISING     = 0x02,
    PC_HEARING_EXTENDED        = 0x0D,
    PC_HEARING_SCAN_RESPONSE   = 0x04, // event type of a legacy report
    PC_HEARING_EXTENDED_ANSWER = 0x08, // bit of an extended report's event type: a scan response
    PC_HEARING_ADDRESS_LENGTH  = 6,

    // HCI commands (Core 5.3, Vol 4, Part E, 7.8); a command is its opcode, a length byte and its parameters.
    PC_HEARING_RESET           = 0x0C03,
    PC_HEARING_SCAN_SETUP      = 0x200B, // type, interval (2), window (2), ...
    PC_HEARING_SCAN_ENABLE     = 0x200C, // enable, ...
    PC_HEARING_EXTENDED_SETUP  = 0x2041, // address type, filter, PHYs, then type, interval (2), window (2) of the first
    PC_HEARING_EXTENDED_ENABLE = 0x2042, // enable, ...
};

static struct {
    bool     scanning; // now
    uint32_t began;
    uint32_t last;
    uint32_t silence;
    uint32_t senders;
    uint32_t adverts;
    uint32_t events;
    uint32_t events_behind;
    uint8_t  traffic_count;
    pc_hearing_traffic_t traffic[PC_HEARING_MAX_LINKS];
    uint16_t scan_interval;
    uint16_t scan_window;
    bool     listened; // in this period
    uint8_t  seen[PC_HEARING_SEEN_BITS / 8];
} pc_live;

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

// Whether `address` wasn't in `seen` yet; it is afterwards.
static bool pc_hearing_new_sender(uint8_t *seen, const uint8_t *address)
{
    uint32_t hash = 2166136261u; // FNV-1a
    for (int i = 0; i < PC_HEARING_ADDRESS_LENGTH; i++) {
        hash = (hash ^ address[i]) * 16777619u;
    }
    hash        = (hash ^ (hash >> 16)) % PC_HEARING_SEEN_BITS;
    uint8_t bit = (uint8_t)(1u << (hash % 8));
    bool    fresh = !(seen[hash / 8] & bit);
    seen[hash / 8] |= bit;
    return fresh;
}

static uint16_t pc_hearing_u16(uint32_t value)
{
    return value > UINT16_MAX ? UINT16_MAX : (uint16_t)value;
}

static uint16_t pc_hearing_read_u16(const uint8_t *from)
{
    return (uint16_t)(from[0] | (from[1] << 8));
}

static uint8_t *pc_hearing_put(uint8_t *out, uint32_t value, int bytes)
{
    for (int i = 0; i < bytes; i++) {
        *out++ = (uint8_t)(value >> (8 * i));
    }
    return out;
}

// =============================================================================
// Public API
// =============================================================================

void pc_hearing_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms)
{
    pc_live.events++;
    if (behind) {
        pc_live.events_behind++;
    }
    // Code, length, subevent, number of reports, then the first report. Controllers send one report an event.
    if (length < 5 || event[0] != PC_HEARING_LE_META) {
        return;
    }
    const uint8_t *address;
    if (event[2] == PC_HEARING_ADVERTISING && length >= 6 + PC_HEARING_ADDRESS_LENGTH) {
        if (event[4] == PC_HEARING_SCAN_RESPONSE) {
            return; // an answer to our own question
        }
        address = &event[6];
    } else if (event[2] == PC_HEARING_EXTENDED && length >= 7 + PC_HEARING_ADDRESS_LENGTH) {
        if (event[4] & PC_HEARING_EXTENDED_ANSWER) {
            return;
        }
        address = &event[7];
    } else {
        return;
    }
    pc_live.adverts++;
    if (now_ms - pc_live.last > pc_live.silence) {
        pc_live.silence = now_ms - pc_live.last;
    }
    pc_live.last = now_ms;
    if (pc_hearing_new_sender(pc_live.seen, address)) {
        pc_live.senders++;
    }
    if (!pc_hearing.running) {
        return;
    }
    pc_hearing_note_silence(now_ms);
    pc_hearing.last = now_ms;
    pc_hearing.adverts++;
    if (behind) {
        pc_hearing.behind++;
    }
    if (pc_hearing_new_sender(pc_hearing.seen, address)) {
        pc_hearing.senders++;
    }
}

void pc_hearing_command(const uint8_t *command, uint32_t length)
{
    if (length < 3) {
        return;
    }
    uint16_t opcode = pc_hearing_read_u16(command);
    if (opcode == PC_HEARING_RESET) {
        pc_live.scanning = false;
    } else if ((opcode == PC_HEARING_SCAN_ENABLE || opcode == PC_HEARING_EXTENDED_ENABLE) && length >= 4) {
        pc_live.scanning = command[3] != 0;
        pc_live.listened |= pc_live.scanning;
    } else if (opcode == PC_HEARING_SCAN_SETUP && length >= 8) {
        pc_live.scan_interval = pc_hearing_read_u16(&command[4]);
        pc_live.scan_window   = pc_hearing_read_u16(&command[6]);
    } else if (opcode == PC_HEARING_EXTENDED_SETUP && length >= 11) {
        pc_live.scan_interval = pc_hearing_read_u16(&command[7]);
        pc_live.scan_window   = pc_hearing_read_u16(&command[9]);
    }
}

void pc_hearing_packet(bool out, const uint8_t *packet, uint32_t length)
{
    if (length < 2) {
        return;
    }
    uint16_t handle = pc_hearing_read_u16(packet) & 0x0FFF; // above it are flags
    uint8_t  at     = 0;
    while (at < pc_live.traffic_count && pc_live.traffic[at].handle != handle) {
        at++;
    }
    if (at == PC_HEARING_MAX_LINKS) {
        return;
    }
    pc_hearing_traffic_t *of = &pc_live.traffic[at];
    if (at == pc_live.traffic_count) {
        *of = (pc_hearing_traffic_t){.handle = handle};
        pc_live.traffic_count++;
    }
    uint16_t *packets = out ? &of->packets_out : &of->packets_in;
    uint16_t *bytes   = out ? &of->bytes_out : &of->bytes_in;
    *packets          = pc_hearing_u16(*packets + 1u);
    *bytes            = pc_hearing_u16(*bytes + length);
}

void pc_hearing_live(uint32_t now_ms, pc_hearing_live_t *live)
{
    uint32_t silence = now_ms - pc_live.last;
    *live            = (pc_hearing_live_t){
                   .listening     = pc_live.scanning || pc_live.listened,
                   .period_ms     = pc_hearing_u16(now_ms - pc_live.began),
                   .scan_interval = pc_live.scan_interval,
                   .scan_window   = pc_live.scan_window,
                   .adverts       = pc_hearing_u16(pc_live.adverts),
                   .senders       = pc_hearing_u16(pc_live.senders),
                   .silence_ms    = pc_hearing_u16(silence > pc_live.silence ? silence : pc_live.silence),
                   .events        = pc_hearing_u16(pc_live.events),
                   .events_behind = pc_hearing_u16(pc_live.events_behind),
                   .traffic_count = pc_live.traffic_count,
    };
    memcpy(live->traffic, pc_live.traffic, sizeof live->traffic);
    if (!live->listening) {
        pc_live.last = now_ms; // silence counts only while it listens
    }
    pc_live.began    = now_ms;
    pc_live.listened = false;
    pc_live.silence  = 0;
    pc_live.senders = pc_live.adverts = pc_live.events = pc_live.events_behind = 0;
    pc_live.traffic_count = 0;
    memset(pc_live.seen, 0, sizeof pc_live.seen);
}

size_t pc_hearing_encode(const pc_hearing_live_t *live, const pc_hearing_link_t *links, uint8_t count, uint8_t *out,
                         size_t out_size)
{
    size_t length = PC_HEARING_HEAD + (size_t)count * PC_HEARING_LINK;
    if (length > out_size) {
        return 0;
    }
    out = pc_hearing_put(out, live->listening ? 1 : 0, 1);
    out = pc_hearing_put(out, live->period_ms, 2);
    out = pc_hearing_put(out, live->scan_interval, 2);
    out = pc_hearing_put(out, live->scan_window, 2);
    out = pc_hearing_put(out, live->adverts, 2);
    out = pc_hearing_put(out, live->senders, 2);
    out = pc_hearing_put(out, live->silence_ms, 2);
    out = pc_hearing_put(out, live->events, 2);
    out = pc_hearing_put(out, live->events_behind, 2);
    out = pc_hearing_put(out, count, 1);
    for (uint8_t i = 0; i < count; i++) {
        out = pc_hearing_put(out, links[i].dev, 1);
        out = pc_hearing_put(out, links[i].map_kind, 1);
        out = pc_hearing_put(out, links[i].interval, 2);
        pc_hearing_traffic_t of = {0};
        for (uint8_t t = 0; t < live->traffic_count; t++) {
            if (live->traffic[t].handle == links[i].handle) {
                of = live->traffic[t];
            }
        }
        out = pc_hearing_put(out, of.packets_in, 2);
        out = pc_hearing_put(out, of.packets_out, 2);
        out = pc_hearing_put(out, of.bytes_in, 2);
        out = pc_hearing_put(out, of.bytes_out, 2);
        memcpy(out, links[i].map, PC_HEARING_MAP_LENGTH);
        out += PC_HEARING_MAP_LENGTH;
    }
    return length;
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
