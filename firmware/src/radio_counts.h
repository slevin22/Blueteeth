/*
 * What a node's Bluetooth controller hears and carries, counted from the packets between it and BTstack, and the
 * RADIO_STATS message made of it (protocol/tunnel.md §11) for the window's Radio page.
 *
 * Counts only: no address of a stranger, name or content is kept. Nothing is counted until radio_counts_start().
 * Nothing here knows BTstack, so it can be tested on any PC (tests/test_radio_counts.c).
 */

#ifndef BLUETEETH_RADIO_COUNTS_H
#define BLUETEETH_RADIO_COUNTS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    RADIO_COUNTS_MAP_LENGTH = 10,
    RADIO_COUNTS_MAX_LINKS  = 8, // NODE_SETTINGS_MAX_DEVICES
    RADIO_COUNTS_HEAD       = 18, // RADIO_STATS before the devices
    RADIO_COUNTS_LINK       = 12 + RADIO_COUNTS_MAP_LENGTH, // each device
};

// How the controller listens for adverts: for `window` of every `interval`, 0.625 ms each; 0 not known.
typedef struct {
    bool     listening;
    uint16_t interval;
    uint16_t window;
} radio_counts_scan_t;

// One connection's traffic, HCI and L2CAP headers included.
typedef struct {
    uint16_t handle;
    uint16_t packets_in;
    uint16_t packets_out;
    uint16_t bytes_in;
    uint16_t bytes_out;
} radio_counts_traffic_t;

// What happened in a period.
typedef struct {
    radio_counts_scan_t    scan; // listening: at any time in the period
    uint16_t               period_ms;
    uint16_t               adverts;
    uint16_t               senders;    // about: they are counted by a bit each, and two may share one
    uint16_t               silence_ms; // the longest time without an advert; can be longer than the period
    uint16_t               events;
    uint16_t               events_behind; // of those, after another in the same USB read (PC node only)
    uint8_t                traffic_count;
    radio_counts_traffic_t traffic[RADIO_COUNTS_MAX_LINKS];
} radio_counts_t;

// One connected device, for RADIO_STATS.
typedef struct {
    uint8_t  dev;      // the node's index for it
    uint8_t  map_kind; // what `map` is: 0 not known, 1 the 37 LE channels, 2 the 79 Classic ones
    uint16_t interval; // LE: how often they meet, 1.25 ms each; else 0
    uint16_t handle;   // whose traffic it is; not sent
    uint8_t  map[RADIO_COUNTS_MAP_LENGTH]; // a bit per channel in use, channel 0 the lowest of the first byte
} radio_counts_link_t;

// Starts counting from nothing; `scan` is how the controller listens now.
void radio_counts_start(uint32_t now_ms, const radio_counts_scan_t *scan);
void radio_counts_stop(void);

// The packets, whole, as they pass. These do nothing while it is stopped.
void radio_counts_event(const uint8_t *event, uint16_t length, bool behind, uint32_t now_ms);
void radio_counts_command(const uint8_t *command, uint32_t length);
void radio_counts_acl(bool out, const uint8_t *packet, uint32_t length);

// What was counted since the last call, or since the start.
void radio_counts_take(uint32_t now_ms, radio_counts_t *counts);

// Writes RADIO_STATS' payload; returns its length, or 0 if it doesn't fit.
size_t radio_counts_encode(const radio_counts_t *counts, const radio_counts_link_t *links, uint8_t count, uint8_t *out,
                           size_t out_size);

// The sender's address (6 bytes) in an event that is an advert, else NULL. A scan response is an answer to our own
// question, so it doesn't count.
const uint8_t *radio_counts_advert(const uint8_t *event, uint16_t length);

// Whether `address` wasn't among `seen` (`bits`, a power of two) yet; it is afterwards.
bool radio_counts_new_sender(uint8_t *seen, uint32_t bits, const uint8_t *address);

#endif // BLUETEETH_RADIO_COUNTS_H
