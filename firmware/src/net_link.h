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

#include "key_slots.h"

// =============================================================================
// Public API
// =============================================================================

// Starts watching for the moment to connect. Call after wifi_init.
void net_link_init(void);

// Stores a key slot and the service's address from a NET_SETUP payload
// (key[32], IPv4[4], port u16 LE; then, in the 104-byte form, the slot and its
// signing public key, protocol/tunnel.md §20.1). False if it can't be stored.
bool net_link_setup(const uint8_t *payload, size_t length);

// Whether the encrypted connection is up, so frames go over it.
bool net_link_ready(void);

// Whether the node has a service key and address (from NET_SETUP over USB).
bool net_link_configured(void);

// Seals and sends one tunnel frame. False if not ready or no room.
bool net_link_send(const uint8_t *frame, size_t length);

// INPUT_OFFER over the Wi-Fi link (§22): input reports go in numbered batches
// from now on, by UDP to the service's `port` (0: none) if they get through.
void net_link_offer_input(uint16_t port);

// Takes an input report for a batch. `generation`: which device has had the
// index `dev`, as its DEV_CONNECTED says; `replaces`: see input_queue.h.
// False if the service hasn't asked for batches or it's too large for one:
// send an INPUT_REPORT then.
bool net_link_input(uint8_t dev, uint8_t generation, bool replaces, uint32_t timestamp,
                    const uint8_t *report, uint16_t length);

// 0 idle, 1 connecting, 2 handshake, 3 connected (WIFI_STATUS's `net`).
uint8_t net_link_state(void);

// Closes the link, if there is one: the Wi-Fi network is about to change.
void net_link_restart(const char *why);

// Fills `text` with why the Wi-Fi link closed since the last call, if it
// did; for a LOG to the service once it's reachable again.
bool net_link_take_report(char *text, size_t size);

// Whether the frame tunnel_node is handling came over the Wi-Fi link (else
// USB), for the rules that depend on it (key slots).
bool net_link_frame_from_wifi(void);

// The key slot of the open Wi-Fi link, or KEY_SLOT_BY_USB if none.
uint8_t net_link_slot(void);

// SLOTS's payload (§20.4), with `link_slot` as its first byte.
void net_link_slots_report(uint8_t link_slot, uint8_t out[KEY_SLOTS_REPORT_SIZE]);

// The signing public key of a slot in use, for updates (§20.5); the built-in
// key while no slot is in use; NULL otherwise.
const uint8_t *net_link_signing_key(uint8_t slot);

// SLOT_SET and SLOT_DISABLE (§20.4): checks, stores and applies. `by` is the
// link's slot, or KEY_SLOT_BY_USB. `which` gets the slot named (0xFF if none
// could be read) and `counter` its change counter after, for SLOT_RESULT.
key_slot_status_t net_link_slot_set(uint8_t by, const uint8_t *payload, size_t length,
                                    uint8_t *which, uint32_t *counter);
key_slot_status_t net_link_slot_disable(uint8_t by, const uint8_t *payload, size_t length,
                                        uint8_t *which, uint32_t *counter);

// After SLOT_RESULT is sent: closes the Wi-Fi link if its own slot changed,
// so it reconnects with the slot as it is now.
void net_link_slot_changed(uint8_t which);

// Prints the link state (console `net`; never the key).
void net_link_print_status(void);

#endif // NET_LINK_H
