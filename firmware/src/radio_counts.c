// What the controller hears and carries. See radio_counts.h.

// =============================================================================
// Includes
// =============================================================================

#include "radio_counts.h"

#include <string.h>

// =============================================================================
// Constants and state
// =============================================================================

enum {
    RADIO_COUNTS_SEEN_BITS = 1024,

    // HCI events (Core 5.3, Vol 4, Part E, 7.7.65).
    RADIO_COUNTS_LE_META         = 0x3E,
    RADIO_COUNTS_ADVERTISING     = 0x02,
    RADIO_COUNTS_EXTENDED        = 0x0D,
    RADIO_COUNTS_SCAN_RESPONSE   = 0x04, // event type of a legacy report
    RADIO_COUNTS_EXTENDED_ANSWER = 0x08, // bit of an extended report's event type: a scan response
    RADIO_COUNTS_ADDRESS         = 6,

    // HCI commands (7.8); a command is its opcode, a length byte and its parameters.
    RADIO_COUNTS_RESET           = 0x0C03,
    RADIO_COUNTS_SCAN_SETUP      = 0x200B, // type, interval (2), window (2), ...
    RADIO_COUNTS_SCAN_ENABLE     = 0x200C, // enable, ...
    RADIO_COUNTS_EXTENDED_SETUP  = 0x2041, // address type, filter, PHYs; type, interval (2), window (2) of the first
    RADIO_COUNTS_EXTENDED_ENABLE = 0x2042, // enable, ...
};

static struct {
    bool                   on;
    bool                   listened; // in this period
    radio_counts_scan_t    scan;     // now
    uint32_t               began;
    uint32_t               last; // when the last advert came
    uint32_t               silence;
    uint32_t               adverts;
    uint32_t               senders;
    uint32_t               events;
    uint32_t               events_behind;
    uint8_t                traffic_count;
    radio_counts_traffic_t traffic[RADIO_COUNTS_MAX_LINKS];
    uint8_t                seen[RADIO_COUNTS_SEEN_BITS / 8];
} radio_counts;

// =============================================================================
// Helpers
// =============================================================================

static uint16_t radio_counts_u16(uint32_t value)
{
    return value > UINT16_MAX ? UINT16_MAX : (uint16_t)value;
}

static uint16_t radio_counts_read_u16(const uint8_t *from)
{
    return (uint16_t)(from[0] | (from[1] << 8));
}

static uint8_t *radio_counts_put(uint8_t *out, uint16_t value)
{
    out[0] = (uint8_t)value;
    out[1] = (uint8_t)(value >> 8);
    return out + 2;
}

// =============================================================================
// Public API
// =============================================================================

const uint8_t *radio_counts_advert(const uint8_t *event, uint16_t length)
{
    // Code, length, subevent, number of reports, then the first report. Controllers send one report an event.
    if (length < 5 || event[0] != RADIO_COUNTS_LE_META) {
        return NULL;
    }
    if (event[2] == RADIO_COUNTS_ADVERTISING && length >= 6 + RADIO_COUNTS_ADDRESS) {
        return event[4] == RADIO_COUNTS_SCAN_RESPONSE ? NULL : &event[6];
    }
    if (event[2] == RADIO_COUNTS_EXTENDED && length >= 7 + RADIO_COUNTS_ADDRESS) {
        return event[4] & RADIO_COUNTS_EXTENDED_ANSWER ? NULL : &event[7];
    }
    return NULL;
}

bool radio_counts_new_sender(uint8_t *seen, uint32_t bits, const uint8_t *address)
{
    uint32_t hash = 2166136261u; // FNV-1a
    for (int i = 0; i < RADIO_COUNTS_ADDRESS; i++) {
        hash = (hash ^ address[i]) * 16777619u;
    }
    hash          = (hash ^ (hash >> 16)) & (bits - 1);
    uint8_t bit   = (uint8_t)(1u << (hash % 8));
    bool    fresh = !(seen[hash / 8] & bit);
    seen[hash / 8] |= bit;
    return fresh;
}

void radio_counts_start(uint32_t now_ms, const radio_counts_scan_t *scan)
{
    memset(&radio_counts, 0, sizeof radio_counts);
    radio_counts.on    = true;
    radio_counts.scan  = *scan;
    radio_counts.began = now_ms;
    radio_counts.last  = now_ms;
}

void radio_counts_stop(void)
{
    radio_counts.on = false;
}

void radio_counts_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms)
{
    if (!radio_counts.on) {
        return;
    }
    radio_counts.events++;
    if (behind) {
        radio_counts.events_behind++;
    }
    const uint8_t *address = radio_counts_advert(event, length);
    if (address == NULL) {
        return;
    }
    radio_counts.adverts++;
    if (now_ms - radio_counts.last > radio_counts.silence) {
        radio_counts.silence = now_ms - radio_counts.last;
    }
    radio_counts.last = now_ms;
    if (radio_counts_new_sender(radio_counts.seen, RADIO_COUNTS_SEEN_BITS, address)) {
        radio_counts.senders++;
    }
}

void radio_counts_command(const uint8_t *command, uint32_t length)
{
    if (!radio_counts.on || length < 3) {
        return;
    }
    radio_counts_scan_t *scan   = &radio_counts.scan;
    uint16_t             opcode = radio_counts_read_u16(command);
    if (opcode == RADIO_COUNTS_RESET) {
        scan->listening = false;
    } else if ((opcode == RADIO_COUNTS_SCAN_ENABLE || opcode == RADIO_COUNTS_EXTENDED_ENABLE) && length >= 4) {
        scan->listening = command[3] != 0;
        radio_counts.listened |= scan->listening;
    } else if (opcode == RADIO_COUNTS_SCAN_SETUP && length >= 8) {
        scan->interval = radio_counts_read_u16(&command[4]);
        scan->window   = radio_counts_read_u16(&command[6]);
    } else if (opcode == RADIO_COUNTS_EXTENDED_SETUP && length >= 11) {
        scan->interval = radio_counts_read_u16(&command[7]);
        scan->window   = radio_counts_read_u16(&command[9]);
    }
}

void radio_counts_acl(bool out, const uint8_t *packet, uint32_t length)
{
    if (!radio_counts.on || length < 2) {
        return;
    }
    uint16_t handle = radio_counts_read_u16(packet) & 0x0FFF; // above it are flags
    uint8_t  at     = 0;
    while (at < radio_counts.traffic_count && radio_counts.traffic[at].handle != handle) {
        at++;
    }
    if (at == RADIO_COUNTS_MAX_LINKS) {
        return;
    }
    radio_counts_traffic_t *of = &radio_counts.traffic[at];
    if (at == radio_counts.traffic_count) {
        *of = (radio_counts_traffic_t){.handle = handle};
        radio_counts.traffic_count++;
    }
    uint16_t *packets = out ? &of->packets_out : &of->packets_in;
    uint16_t *bytes   = out ? &of->bytes_out : &of->bytes_in;
    *packets          = radio_counts_u16(*packets + 1u);
    *bytes            = radio_counts_u16(*bytes + length);
}

void radio_counts_take(uint32_t now_ms, radio_counts_t *counts)
{
    uint32_t silence = now_ms - radio_counts.last;
    *counts          = (radio_counts_t){
                 .scan          = radio_counts.scan,
                 .period_ms     = radio_counts_u16(now_ms - radio_counts.began),
                 .adverts       = radio_counts_u16(radio_counts.adverts),
                 .senders       = radio_counts_u16(radio_counts.senders),
                 .silence_ms    = radio_counts_u16(silence > radio_counts.silence ? silence : radio_counts.silence),
                 .events        = radio_counts_u16(radio_counts.events),
                 .events_behind = radio_counts_u16(radio_counts.events_behind),
                 .traffic_count = radio_counts.traffic_count,
    };
    counts->scan.listening |= radio_counts.listened;
    memcpy(counts->traffic, radio_counts.traffic, sizeof counts->traffic);

    radio_counts_scan_t scan = radio_counts.scan;
    uint32_t            last = counts->scan.listening ? radio_counts.last : now_ms; // silence is while it listens
    radio_counts_start(now_ms, &scan);
    radio_counts.last = last;
}

size_t radio_counts_encode(const radio_counts_t *counts, const radio_counts_link_t *links, uint8_t count, uint8_t *out,
                           size_t out_size)
{
    size_t length = RADIO_COUNTS_HEAD + (size_t)count * RADIO_COUNTS_LINK;
    if (length > out_size) {
        return 0;
    }
    *out++ = counts->scan.listening ? 1 : 0;
    out    = radio_counts_put(out, counts->period_ms);
    out    = radio_counts_put(out, counts->scan.interval);
    out    = radio_counts_put(out, counts->scan.window);
    out    = radio_counts_put(out, counts->adverts);
    out    = radio_counts_put(out, counts->senders);
    out    = radio_counts_put(out, counts->silence_ms);
    out    = radio_counts_put(out, counts->events);
    out    = radio_counts_put(out, counts->events_behind);
    *out++ = count;
    for (uint8_t i = 0; i < count; i++) {
        radio_counts_traffic_t of = {0};
        for (uint8_t t = 0; t < counts->traffic_count; t++) {
            if (counts->traffic[t].handle == links[i].handle) {
                of = counts->traffic[t];
            }
        }
        *out++ = links[i].dev;
        *out++ = links[i].map_kind;
        out    = radio_counts_put(out, links[i].interval);
        out    = radio_counts_put(out, of.packets_in);
        out    = radio_counts_put(out, of.packets_out);
        out    = radio_counts_put(out, of.bytes_in);
        out    = radio_counts_put(out, of.bytes_out);
        memcpy(out, links[i].map, RADIO_COUNTS_MAP_LENGTH);
        out += RADIO_COUNTS_MAP_LENGTH;
    }
    return length;
}
