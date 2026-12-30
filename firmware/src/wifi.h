/*
 * Wi-Fi on the node (gui-plan §7). The node joins the network stored in
 * flash, if any, with power saving off for latency. Credentials never leave
 * the node and are never printed.
 */

#ifndef WIFI_H
#define WIFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Joins the stored network, if there is one. Call after cyw43_arch_init.
void wifi_init(void);

// Stores a network and joins it. An empty password means an open network.
// Returns false if the name or password is too long or can't be stored.
bool wifi_set(const char *ssid, const char *password);

// Forgets the stored network and leaves it.
void wifi_forget(void);

// The state for WIFI_STATUS (protocol/tunnel.md §8). `ssid` gets the
// network name, NUL-terminated (33 bytes).
typedef struct {
    bool    configured;
    int8_t  link_status; // CYW43_LINK_*
    int8_t  rssi;        // dBm, 0 if unknown
    uint8_t channel;     // the access point's, 0 if unknown (joined by name only)
    uint8_t ip[4];
    char    ssid[33];
} wifi_state_t;
void wifi_get_state(wifi_state_t *state);

// One network a scan found (the strongest access point for each name).
typedef struct {
    char    ssid[33];
    int8_t  rssi;    // dBm
    uint8_t channel;
    bool    secured;
} wifi_network_seen_t;

enum { WIFI_SCAN_MAX = 24 };

// Leaves the network before a restart, so the access point lets the node join
// again at once. Takes 0.1 s; nothing goes out after it.
void wifi_leave_for_restart(void);

// What joining took since start-up, step by step, for the service's log. True
// once, after the first time Wi-Fi was up.
bool wifi_take_start_report(char *text, size_t size);

// Starts a scan for networks (2.4 GHz only: the CYW43439 has no 5 GHz).
// Joining pauses while it runs. tunnel_node_wifi_scan_done() is called when
// it ends. Returns false if it can't start.
bool wifi_scan_start(void);

// The last scan's networks, strongest first. Returns how many.
int wifi_scan_results(const wifi_network_seen_t **networks);

// Stops (true) or resumes (false) joining the stored network, for the setup
// access point (node_page.c): a join attempt would move the radio off its
// channel.
void wifi_pause(bool paused);

// Whether Wi-Fi setup from the BOOTSEL button may start: NULL if so (no
// network stored, or it hasn't been joined for 3 minutes), else why not.
const char *wifi_setup_refused(void);

// The setup network (node_page.c): a WPA2 access point named `ssid`, and
// its lwIP interface. Stopping it makes the station interface lwIP's default
// again. Returns false if it can't start.
struct netif;
bool wifi_ap_start(const char *ssid, const char *password);
void wifi_ap_stop(void);
struct netif *wifi_ap_netif(void);

#if BLUETEETH_ESP32
// Whether ESP-IDF splits every 100 ms of the radio between Wi-Fi and
// Bluetooth. Off, each takes it as it needs it (docs/esp32.md).
void wifi_timed_sharing(bool on);
#endif

// Whether the station interface is up with an address.
bool wifi_sta_link_up(void);

// Prints the state, network name, address and signal (no password).
void wifi_print_status(void);

// Troubleshooting from the console ("wifi mode <0-2>", "wifi rejoin").
bool wifi_debug_set_mode(int index);
void wifi_debug_rejoin(void);

#endif // WIFI_H
