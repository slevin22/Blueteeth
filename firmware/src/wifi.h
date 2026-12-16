/*
 * Wi-Fi on the node (gui-plan §7). The node joins the network stored in
 * flash, if any, with power saving off for latency. Credentials never leave
 * the node and are never printed.
 */

#ifndef WIFI_H
#define WIFI_H

#include <stdbool.h>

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

// Prints the state, network name, address and signal (no password).
void wifi_print_status(void);

#endif // WIFI_H
