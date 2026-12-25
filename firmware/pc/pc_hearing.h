/*
 * How much of the Bluetooth LE advertising around it the PC's adapter hears, so that it shows whether it hears less
 * while devices are connected (docs/pc-adapter-plan.md §15). Strangers' adverts will do: nobody has to press
 * anything. Counts only; no address, name or content is kept.
 *
 * Two uses: a line for the log now and then, and RADIO_STATS once a second for the window's Radio page
 * (protocol/tunnel.md §11), which also has the traffic.
 *
 * Nothing here knows BTstack or the system, so it can be tested on any PC (tests/test_pc_hearing.c).
 */

#ifndef BLUETEETH_PC_HEARING_H
#define BLUETEETH_PC_HEARING_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// One HCI event as it came over USB. `behind`: it came after another in the same read.
void pc_hearing_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms);

// Called now and then with how many devices are connected. True when a period is over, with a line for the log in
// `text`: every 10 minutes, or once `connected` changed. One shorter than 30 s says too little and is dropped.
bool pc_hearing_tick(int connected, uint32_t now_ms, char *text, size_t text_size);

// An HCI command on its way out: whether, and how much of the time, the adapter listens for adverts.
void pc_hearing_command(const uint8_t *command, uint32_t length);

// An ACL packet, to or from the adapter: its first two bytes hold the connection's handle; the rest isn't read.
void pc_hearing_packet(bool out, const uint8_t *packet, uint32_t length);

enum { PC_HEARING_MAP_LENGTH = 10, PC_HEARING_MAX_LINKS = 16 };

// One connection's traffic in the period, HCI and L2CAP headers included.
typedef struct {
    uint16_t handle;
    uint16_t packets_in;
    uint16_t packets_out;
    uint16_t bytes_in;
    uint16_t bytes_out;
} pc_hearing_traffic_t;

// What happened since the last call.
typedef struct {
    bool     listening;     // at any time in the period
    uint16_t period_ms;
    uint16_t scan_interval; // it listens for `window` of every `interval`, 0.625 ms each; 0 unknown
    uint16_t scan_window;
    uint16_t adverts;
    uint16_t senders;       // about: see PC_HEARING_SEEN_BITS
    uint16_t silence_ms;    // the longest time without an advert; can be longer than the period
    uint16_t events;
    uint16_t events_behind; // of those, after another in the same read
    uint8_t              traffic_count;
    pc_hearing_traffic_t traffic[PC_HEARING_MAX_LINKS];
} pc_hearing_live_t;

void pc_hearing_live(uint32_t now_ms, pc_hearing_live_t *live);

// One connected device, for RADIO_STATS.
typedef struct {
    uint8_t  dev;      // the node's index for it
    uint8_t  map_kind; // what `map` is: 0 not known, 1 the 37 LE channels, 2 the 79 Classic ones
    uint16_t interval; // LE: how often they meet, 1.25 ms each; else 0
    uint16_t handle;   // whose traffic it is; not sent
    uint8_t  map[PC_HEARING_MAP_LENGTH]; // a bit per channel in use, channel 0 the lowest of the first byte
} pc_hearing_link_t;

enum {
    PC_HEARING_HEAD = 18, // RADIO_STATS before the devices
    PC_HEARING_LINK = 12 + PC_HEARING_MAP_LENGTH, // each device
};

// Writes RADIO_STATS' payload; returns its length, or 0 if it doesn't fit.
size_t pc_hearing_encode(const pc_hearing_live_t *live, const pc_hearing_link_t *links, uint8_t count, uint8_t *out,
                         size_t out_size);

// The radio was off: what was counted up to now isn't a whole period.
void pc_hearing_restart(void);

#endif // BLUETEETH_PC_HEARING_H
