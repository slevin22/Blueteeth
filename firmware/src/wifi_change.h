/*
 * Changing the Wi-Fi network from the window, for a node on Wi-Fi too
 * (protocol/tunnel.md §8, WIFI_CHANGE). With a test, the network stored stays
 * until the new one has proved itself: a server was reached over it. If none
 * is in time, or the node restarts meanwhile, the node is back on the old one.
 *
 * The board's Wi-Fi code (wifi.c, esp32/main/wifi_esp32.c) asks for the next
 * step once a second and does it.
 */

#ifndef BLUETEETH_WIFI_CHANGE_H
#define BLUETEETH_WIFI_CHANGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "wifi_store.h"

enum {
    WIFI_CHANGE_ANSWER_MS = 500,   // for the answer to leave before the network does
    WIFI_CHANGE_TRY_MS    = 90000, // then back to the old one
    WIFI_CHANGE_STEADY_MS = 3000,  // an address this long, where it is proof enough
    WIFI_CHANGE_REPORT    = 6,     // bytes of WIFI_CHANGE_STATE
};

// How a change went (WIFI_CHANGE_STATE).
enum {
    WIFI_CHANGE_REFUSED   = 0,
    WIFI_CHANGE_TRYING    = 1,
    WIFI_CHANGE_KEPT      = 2, // it works
    WIFI_CHANGE_WENT_BACK = 3,
    WIFI_CHANGE_STORED    = 4, // without a test
};

// Why: for one that went back, WIFI_STATUS's link status at its best (below 0
// failed, 1 joining, 2 no address, 3 joined but no server), or one of these.
enum {
    WIFI_CHANGE_WHY_RESTARTED = 4,
    WIFI_CHANGE_WHY_FLASH     = 5,
    WIFI_CHANGE_WHY_INVALID   = 6,
    WIFI_CHANGE_WHY_BUSY      = 7, // updating, or its set-up network is open
};

// What the board's Wi-Fi code does next.
typedef enum {
    WIFI_CHANGE_NOTHING,
    WIFI_CHANGE_TRY,     // join wifi_change_network(), and store nothing of it
    WIFI_CHANGE_JOIN,    // join the network stored just now
    WIFI_CHANGE_KEEP,    // the network joined is the stored one from now on
    WIFI_CHANGE_GO_BACK, // join the stored network again, if there is one
} wifi_change_step_t;

// At start-up, before joining: ends a change that a restart cut short.
void wifi_change_init(void);

// WIFI_CHANGE. `busy`: the node can't leave its network now.
void wifi_change_request(const uint8_t *payload, size_t length, bool busy, uint32_t now_ms);

// A server started a session over the Wi-Fi link: it opened a sealed record.
void wifi_change_service_reached(void);

// `status` is CYW43_LINK_*. `address_enough`: no server can be reached over
// Wi-Fi now (the service is on USB, or the node knows none), so an address
// is proof.
wifi_change_step_t wifi_change_next(uint32_t now_ms, int status, bool address_enough);

// Whether the network being joined is one on trial.
bool wifi_change_trying(void);

// The network to join: the one on trial, or the stored one.
bool wifi_change_network(wifi_network_t *network);

// The network was set or forgotten another way: this change is over.
void wifi_change_cancel(void);

// The last change, for WIFI_CHANGE_STATE. False if there was none.
bool wifi_change_report(uint8_t out[WIFI_CHANGE_REPORT]);

#endif
