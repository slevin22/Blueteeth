/*
 * The tunnel over Wi-Fi (gui-plan §7.1, protocol/tunnel.md §8): an
 * encrypted TCP connection from the node to the service.
 *
 * The service gives the node a 256-bit key and its address while the node is
 * on USB (NET_SETUP). On Wi-Fi, the node connects to that address whenever
 * the service isn't talking to it over USB. Each connection starts with a
 * nonce and ephemeral X25519 exchange (link version 2, firmware 0.11.14:
 * net_kx.h); both directions then carry tunnel frames sealed with
 * ChaCha20-Poly1305 under keys made from the shared key, both nonces and the
 * X25519 shared secret, so a key that leaks later opens no recorded session.
 */

#ifndef NET_LINK_H
#define NET_LINK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Starts watching for the moment to connect. Call after wifi_init.
void net_link_init(void);

// Stores the key and the service's address from a NET_SETUP payload
// (key[32], IPv4[4], port u16 LE). Returns false if it can't be stored.
bool net_link_setup(const uint8_t *payload, size_t length);

// Whether the encrypted connection is up, so frames go over it.
bool net_link_ready(void);

// Whether the node has a service key and address (from NET_SETUP over USB).
bool net_link_configured(void);

// Seals and sends one tunnel frame. False if not ready or no room.
bool net_link_send(const uint8_t *frame, size_t length);

// 0 idle, 1 connecting, 2 handshake, 3 connected (WIFI_STATUS's `net`).
uint8_t net_link_state(void);

// Fills `text` with why the Wi-Fi link closed since the last call, if it
// did; for a LOG to the service once it's reachable again.
bool net_link_take_report(char *text, size_t size);

// Prints the link state (console `net`; never the key).
void net_link_print_status(void);

#endif // NET_LINK_H
