/*
 * The tunnel over Wi-Fi. See net_link.h and protocol/tunnel.md §8.
 */

// =============================================================================
// Includes
// =============================================================================

#include "net_link.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "beacon.h"
#include "btstack.h"
#if BLUETEETH_CONSOLE_USB
#include "console_node.h"
#endif
#include "fw_signing_key.h"
#include "input_queue.h"
#include "key_slots.h"
#include "le.h"
#include "lwip/ip4_addr.h"
#include "lwip/tcp.h"
#include "lwip/udp.h"
#include "mbedtls/chachapoly.h"
#include "net_kx.h"
#include "pico/cyw43_arch.h"
#include "pico/rand.h"
#include "pico/time.h"
#include "pico/unique_id.h"
#include "node_settings.h"
#include "radio.h"
#include "rx_buffer.h"
#include "storage.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"
#include "usb_link.h"
#include "wifi.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    NET_KEY_SIZE    = 32,
    NET_NONCE_SIZE  = 16,
    NET_TAG_SIZE    = 16,
    NET_SERIAL_SIZE = 16,          // the board ID in hex, as the USB serial number
    NET_PUBLIC_SIZE = NET_KX_SIZE, // an ephemeral X25519 public key
    // The hello, then (link version 2) the node's ephemeral public key.
    NET_HELLO_SIZE = 4 + 1 + NET_SERIAL_SIZE + NET_NONCE_SIZE + NET_PUBLIC_SIZE,
    // The service's answer: its nonce, ephemeral public key and key slot.
    NET_ANSWER_SIZE = NET_NONCE_SIZE + NET_PUBLIC_SIZE + 1,
    NET_SETUP_SIZE  = NET_KEY_SIZE + 4 + 2,
    // NET_SETUP with a slot (§20.1): then the slot and its signing key.
    NET_SETUP_SLOT_SIZE = NET_SETUP_SIZE + 1 + KEY_SLOT_PUBLIC_SIZE,
    NET_RECORD_MAX      = TUNNEL_MAX_FRAME + NET_TAG_SIZE,
    NET_RX_SIZE         = 2 * (2 + NET_RECORD_MAX),
    NET_CHECK_MS        = 1000,
    NET_RETRY_MS        = 3000, // wait between connection attempts
    NET_HANDSHAKE_MS    = 5000, // give up on a connection that doesn't finish
    // While it isn't listening to beacons yet (NET_LOOK_AFTER_MS) it only has
    // the server it knows, its home if it has one: several short tries, as a
    // packet lost just after joining Wi-Fi is sent again only after 3 s.
    NET_QUICK_CHECK_MS   = 250,
    NET_QUICK_CONNECT_MS = 1500, // for the TCP connection, and again for the handshake
    NET_QUICK_RETRY_MS   = 500,
    // A connected link with nothing from the service this long, confirmations
    // of input included, is dead (it PINGs every 200 ms): a half-open TCP
    // connection, the PC asleep or moved, is closed, so the node reconnects
    // and listens to beacons.
    NET_SILENCE_MS = 5000,
    // Link version 3 (key slots, firmware 0.12.0; version 2's forward
    // secrecy). Never lower: a node that fell back would let a man in the
    // middle choose the weaker one.
    NET_LINK_VERSION = 3,

    // Marked as urgent (DSCP EF): Wi-Fi's voice queue, ahead of downloads
    // and video, wherever the mark is looked at (§22).
    NET_TOS_URGENT = 0xB8,

    // Input reports in datagrams (§22): the session's id, the datagram
    // count, then a sealed batch, or the number the service confirms.
    NET_INPUT_ID_SIZE      = 8,
    NET_INPUT_HEADER_SIZE  = NET_INPUT_ID_SIZE + 8,
    NET_INPUT_CONFIRM_SIZE = 4,
#if BLUETEETH_CONSOLE_USB
    // What a console's players hold also comes this way (§23.1): 4 slots and
    // 16 button changes take 150 bytes; room for fields added later.
    NET_INPUT_PLAIN_MAX = 256,
#else
    NET_INPUT_PLAIN_MAX = NET_INPUT_CONFIRM_SIZE, // the ATOM U has no memory to spare
#endif
    NET_INPUT_ANSWER_MAX = NET_INPUT_HEADER_SIZE + NET_INPUT_PLAIN_MAX + NET_TAG_SIZE,
    // With this many segments not acknowledged the link has stalled: what
    // is queued behind them would only be old when it arrives. A good link
    // with several busy controllers has fewer.
    NET_INPUT_SEGMENTS = 16,

    // The service's beacon (protocol/tunnel.md §18).
    NET_LOOK_AFTER_MS = 10000, // link down this long: listen to beacons
    NET_FLASH_GAP_MS  = 60000, // a moved address is stored at most this often
    // Well-formed datagrams checked per second, at most: all sources, and
    // each source address (of the few kept track of). Others don't count.
    NET_BEACON_CHECKS     = 256,
    NET_BEACON_PER_SOURCE = 16,
    NET_BEACON_SOURCES    = 8,
    // A beacon further ahead of the last one accepted since start-up than
    // this (plus the time since) is refused (§18 rule 3).
    NET_REPLAY_SIZE = 4 + BEACON_NONCE_SIZE, // timestamp u32 LE, nonce
};

// The hello's magic, kept byte-for-byte from the project's old name
// (docs/rename.md): it is protocol, not branding, and nodes depend on it.
static const uint8_t NET_MAGIC[4] = {'R', 'M', 'B', 'A'};

// Our TLV tag for the service's address, after a key ("Roam NET"). Before
// key slots the key here was the node's only key; it moves to slot 0 once.
#define NET_TAG (((uint32_t)'R' << 24) | ((uint32_t)'N' << 16) | ((uint32_t)'E' << 8) | 'T')
// The last beacon accepted when the address was stored ("Roam Net Discovery
// Beacon"): beacons older than it are refused after a restart too.
#define NET_REPLAY_TAG (((uint32_t)'R' << 24) | ((uint32_t)'N' << 16) | ((uint32_t)'D' << 8) | 'B')
// One record per key slot: "BTs0" to "BTs7" (§20).
#define NET_SLOT_TAG(slot) \
    (((uint32_t)'B' << 24) | ((uint32_t)'T' << 16) | ((uint32_t)'s' << 8) | (uint32_t)('0' + (slot)))

// =============================================================================
// Types
// =============================================================================

typedef enum {
    NET_IDLE,       // no connection
    NET_CONNECTING, // TCP connecting
    NET_HANDSHAKE,  // hello sent, waiting for the service's nonce and public key
    NET_READY,      // sealed frames both ways
} net_state_t;

// Input reports in numbered batches (§22), for one session. Made with it and
// gone with it: an ESP32 has no static memory left for this.
typedef struct {
    input_queue_t              queue;
    bool                       on;   // the service asked for batches
    uint16_t                   port; // the service's, for datagrams; 0 none
    struct udp_pcb            *pcb;
    uint8_t                    id[NET_INPUT_ID_SIZE];
    mbedtls_chachapoly_context tx;
    mbedtls_chachapoly_context rx;
    uint64_t                   tx_counter;
    uint64_t                   rx_counter; // the lowest the next answer may have
} net_input_t;

// =============================================================================
// State
// =============================================================================

static uint8_t                net_setup[NET_SETUP_SIZE]; // (old key), IPv4, port (LE)
static bool                   net_configured; // an address and a slot in use
static key_slots_t            net_slots;
static uint8_t                net_slot = KEY_SLOT_BY_USB; // the open link's slot
static bool                   net_dispatching; // handing a frame from the link to tunnel_node
static net_state_t            net_state;
static struct tcp_pcb        *net_pcb;
static uint32_t               net_next_try_ms;
static uint32_t               net_state_since_ms;
static uint8_t                net_node_nonce[NET_NONCE_SIZE];
// This connection's ephemeral X25519 key pair: made before connecting, the
// secret wiped once the session keys are made (or the link closes).
static uint8_t                net_ephemeral[NET_KX_SIZE];
static uint8_t                net_node_public[NET_PUBLIC_SIZE];
static bool                   net_have_ephemeral;
// How long the last key exchange's two X25519 operations took (status).
static uint32_t               net_kx_public_us;
static uint32_t               net_kx_shared_us;
static mbedtls_chachapoly_context net_tx;
static mbedtls_chachapoly_context net_rx;
static uint64_t               net_tx_counter;
static uint64_t               net_rx_counter;
static uint8_t                net_rx_buffer[NET_RX_SIZE];

// Why the link last closed, kept until the service hears about it (LOG at
// the next SYNC, over USB or Wi-Fi): a node that drops off Wi-Fi can't say
// why at the time.
static char     net_first_why[56];
static char     net_last_why[150]; // room for a record failure's details
static uint32_t net_first_why_ms;
static uint32_t net_last_why_ms;
static uint32_t net_unreported;
static size_t                 net_rx_used;
static uint8_t                net_plain[TUNNEL_MAX_FRAME];
// Why the last record failed to open, with what was going on (sent in the
// next connection's report; docs/ota.md, "frame failed to open").
static char                   net_open_why[150];
static uint8_t                net_last_frame_type;
static uint32_t               net_last_frame_ms; // how long it took to handle
static uint8_t                net_record[2 + NET_RECORD_MAX];
// An encrypted record lwIP had no memory for. Its counter is spent, so it
// must go before any other: it's sent again when memory frees up (a segment
// acknowledged, or the next timer tick) and new frames are refused meanwhile
// (dropped, as USB does when full). Closing the link instead (before 0.11.7)
// dropped node B's Wi-Fi link whenever a Joy-Con's reports backed up.
static size_t                 net_pending_length;
static tunnel_reader_t        net_reader;
static uint32_t               net_connections;
static uint32_t               net_failures;
static btstack_timer_source_t net_timer;

static net_input_t            *net_input; // while connected, if there was memory for it
static btstack_timer_source_t  net_input_timer;
static bool                    net_input_timed;

// The service's beacon (§18, §20.3). Its key is made from a slot's link key
// for each beacon checked; like it, it's never logged.
static struct udp_pcb  *net_beacon_pcb;
static uint32_t         net_last_ready_ms; // the link last up, or Wi-Fi last down
static beacon_replay_t  net_replay;
static bool             net_store_due;     // a moved address waits to be stored
static bool             net_stored_once;   // since start-up
static uint32_t         net_stored_ms;
static uint32_t         net_check_second_ms;
static uint32_t         net_checks;        // in the second from net_check_second_ms
static uint32_t         net_beacons_accepted;
static uint32_t         net_beacons_refused;
static uint32_t         net_moves;
// Checks per source address in the second from net_check_second_ms.
static uint32_t         net_source_address[NET_BEACON_SOURCES];
static uint32_t         net_source_checks[NET_BEACON_SOURCES];
static int              net_sources;
// When a record last opened, while connected.
static uint32_t         net_record_ms;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t net_now_ms(void)
{
    return btstack_run_loop_get_time_ms();
}

// Whether the node has only the server it knows to call: no link, and not yet
// listening to beacons.
static bool net_quick(void)
{
    return net_state != NET_READY && net_now_ms() - net_last_ready_ms < NET_LOOK_AFTER_MS;
}

static void net_set_state(net_state_t state)
{
    bool changed       = net_state != state;
    if (net_state == NET_READY || state == NET_READY) {
        net_last_ready_ms = net_now_ms();
    }
    net_state          = state;
    net_state_since_ms = net_now_ms();
    if (changed) {
        tunnel_node_wifi_changed();
    }
}

// Stores one slot's record. False if flash refused it.
static bool net_store_slot(uint8_t slot, const key_slot_t *record)
{
    uint8_t data[KEY_SLOT_RECORD_SIZE];
    key_slot_encode(record, data);
    bool ok = storage_set(NET_SLOT_TAG(slot), data, sizeof data);
    net_kx_wipe(data, sizeof data);
    return ok;
}

// The address, and the key slots. A node set up before key slots has its key
// in NET_TAG only: it becomes slot 0, with the built-in signing key (§20).
static bool net_load(void)
{
    key_slots_init(&net_slots);
    if (!storage_ready()) {
        return false;
    }
    uint8_t data[KEY_SLOT_RECORD_SIZE];
    bool    any_record = false;
    for (uint8_t i = 0; i < KEY_SLOTS; i++) {
        int length = storage_get(NET_SLOT_TAG(i), data, sizeof data);
        any_record = any_record || length > 0;
        if (length > 0 && !key_slot_decode(data, (size_t)length, &net_slots.slot[i])) {
            printf("[net] slot %u: record doesn't parse; read as empty\n", i);
        }
    }
    net_kx_wipe(data, sizeof data);
    bool have_address = storage_get(NET_TAG, net_setup, sizeof net_setup) == (int)sizeof net_setup;
    // Once only: with any slot's record there, even a disabled one's, the old
    // key was moved before, and may have been replaced or disabled since.
    if (have_address && !any_record && key_slots_never_used(&net_slots)) {
        uint8_t set[KEY_SLOT_SET_SIZE];
        set[0] = 0;
        memcpy(&set[1], net_setup, NET_KEY_SIZE);
        memcpy(&set[1 + NET_KEY_SIZE], FW_SIGNING_PUBLIC_KEY, KEY_SLOT_PUBLIC_SIZE);
        key_slot_t planned;
        uint8_t    which = 0;
        if (key_slots_plan_set(&net_slots, KEY_SLOT_BY_USB, set, sizeof set, &planned, &which) ==
                KEY_SLOT_DONE &&
            net_store_slot(0, &planned)) {
            key_slots_commit(&net_slots, 0, &planned);
            printf("[net] the node's key is now key slot 0\n");
        } else {
            net_kx_wipe(&planned, sizeof planned);
        }
        net_kx_wipe(set, sizeof set);
    }
    // The old key isn't needed in RAM: links use the slots.
    net_kx_wipe(net_setup, NET_KEY_SIZE);
    return have_address && key_slots_any_in_use(&net_slots);
}

static void net_wipe_ephemeral(void)
{
    net_kx_wipe(net_ephemeral, sizeof net_ephemeral);
    net_have_ephemeral = false;
}

static void net_input_end(void)
{
    if (net_input_timed) {
        btstack_run_loop_remove_timer(&net_input_timer);
        net_input_timed = false;
    }
    if (net_input == NULL) {
        return;
    }
    if (net_input->pcb != NULL) {
        udp_remove(net_input->pcb);
    }
    mbedtls_chachapoly_free(&net_input->tx);
    mbedtls_chachapoly_free(&net_input->rx);
    net_kx_wipe(net_input, sizeof *net_input);
    free(net_input);
    net_input = NULL;
}

// The datagram keys and the session's id (§22), from the session's keys.
// Without memory for it all, input stays on the link as it was.
static void net_input_begin(const uint8_t n2s[NET_KX_SIZE], const uint8_t s2n[NET_KX_SIZE])
{
    net_input_end();
    net_input = calloc(1, sizeof *net_input);
    if (net_input == NULL) {
        printf("[net] no memory for input batches\n");
        return;
    }
    mbedtls_chachapoly_init(&net_input->tx);
    mbedtls_chachapoly_init(&net_input->rx);
    uint8_t tx[NET_KX_SIZE];
    uint8_t rx[NET_KX_SIZE];
    uint8_t id[NET_KX_SIZE];
    bool    ok = net_kx_hmac(n2s, NET_KX_LABEL_INPUT_N2S, NULL, NULL, 0, tx) &&
              net_kx_hmac(s2n, NET_KX_LABEL_INPUT_S2N, NULL, NULL, 0, rx) &&
              net_kx_hmac(n2s, NET_KX_LABEL_INPUT_ID, NULL, NULL, 0, id) &&
              mbedtls_chachapoly_setkey(&net_input->tx, tx) == 0 &&
              mbedtls_chachapoly_setkey(&net_input->rx, rx) == 0;
    memcpy(net_input->id, id, sizeof net_input->id);
    net_kx_wipe(tx, sizeof tx);
    net_kx_wipe(rx, sizeof rx);
    net_kx_wipe(id, sizeof id);
    if (!ok) {
        net_input_end();
    }
}

static void net_wipe_keys(void)
{
    net_input_end();
    mbedtls_chachapoly_free(&net_tx);
    mbedtls_chachapoly_free(&net_rx);
    net_wipe_ephemeral();
    net_tx_counter = 0;
    net_rx_counter = 0;
    net_slot       = KEY_SLOT_BY_USB;
}

// Random bytes from the RP2350's TRNG-seeded generator (pico_rand), as for
// the nonces: for the ephemeral secrets and mbedtls's blinding.
static int net_random(void *context, unsigned char *out, size_t length)
{
    (void)context;
    while (length > 0) {
        uint32_t random = get_rand_32();
        size_t   count  = length < sizeof random ? length : sizeof random;
        memcpy(out, &random, count);
        out += count;
        length -= count;
    }
    return 0;
}

// A fresh ephemeral key pair for the next connection. False if mbedtls failed.
static bool net_make_ephemeral(void)
{
    net_random(NULL, net_ephemeral, sizeof net_ephemeral);
    uint32_t started    = time_us_32();
    net_have_ephemeral  = net_kx_public(net_ephemeral, net_node_public, net_random, NULL);
    net_kx_public_us    = time_us_32() - started;
    if (!net_have_ephemeral) {
        net_wipe_ephemeral();
    }
    return net_have_ephemeral;
}

static void net_note(const char *why)
{
    uint32_t now = net_now_ms();
    if (net_unreported == 0) {
        snprintf(net_first_why, sizeof net_first_why, "%s", why);
        net_first_why_ms = now;
    }
    snprintf(net_last_why, sizeof net_last_why, "%s", why);
    net_last_why_ms = now;
    net_unreported++;
}

// Closes the connection (if any) and waits before trying again.
static void net_close(const char *why)
{
    if (net_pcb != NULL) {
        tcp_arg(net_pcb, NULL);
        tcp_recv(net_pcb, NULL);
        tcp_err(net_pcb, NULL);
        tcp_sent(net_pcb, NULL);
        // Abort rather than close: callers in lwIP callbacks then return
        // ERR_ABRT, and a reset is fine for a link that will reconnect.
        tcp_abort(net_pcb);
        net_pcb = NULL;
    }
    if (net_state != NET_IDLE && why != NULL) {
        printf("[net] closed: %s\n", why);
        net_failures++;
        net_note(why);
    }
    net_wipe_keys();
    net_rx_used        = 0;
    net_pending_length = 0;
    net_set_state(NET_IDLE);
    net_next_try_ms =
        net_now_ms() + (wifi_sta_link_up() && net_quick() ? NET_QUICK_RETRY_MS : NET_RETRY_MS);
}

// Link version 3 (§8, §20.2): the X25519 shared secret with the service's
// public key, then the session keys from it, the link key of the slot the
// service named, both nonces, both public keys and the slot. The ephemeral
// secret and the shared secret are wiped here, so a link key that leaks later
// opens no recorded session. False if the slot isn't in use, the service's
// key is refused (a low-order point: an all-zero shared secret) or mbedtls
// fails.
static bool net_start_session(const uint8_t answer[NET_ANSWER_SIZE])
{
    const uint8_t *service_nonce  = answer;
    const uint8_t *service_public = &answer[NET_NONCE_SIZE];
    uint8_t        slot           = answer[NET_NONCE_SIZE + NET_PUBLIC_SIZE];
    const uint8_t *link_key       = key_slots_link_key(&net_slots, slot);
    if (link_key == NULL) {
        net_wipe_ephemeral();
        return false;
    }
    uint8_t        shared[NET_KX_SIZE];
    uint8_t        n2s[NET_KX_SIZE];
    uint8_t        s2n[NET_KX_SIZE];
    mbedtls_chachapoly_init(&net_tx);
    mbedtls_chachapoly_init(&net_rx);
    uint32_t started = time_us_32();
    bool     ok      = net_have_ephemeral &&
              net_kx_shared(net_ephemeral, service_public, shared, net_random, NULL);
    net_kx_shared_us = time_us_32() - started;
    net_wipe_ephemeral();
    ok = ok &&
         net_kx_session_keys_v3(link_key, net_node_nonce, service_nonce, shared, net_node_public,
                                service_public, slot, n2s, s2n) &&
         mbedtls_chachapoly_setkey(&net_tx, n2s) == 0 &&
         mbedtls_chachapoly_setkey(&net_rx, s2n) == 0;
    if (ok) {
        net_input_begin(n2s, s2n);
    }
    net_kx_wipe(shared, sizeof shared);
    net_kx_wipe(n2s, sizeof n2s);
    net_kx_wipe(s2n, sizeof s2n);
    net_tx_counter = 0;
    net_rx_counter = 0;
    net_slot       = ok ? slot : KEY_SLOT_BY_USB;
    return ok;
}

// The 96-bit nonce: the record counter (LE) then four zero bytes.
static void net_nonce(uint64_t counter, uint8_t nonce[12])
{
    le_wr64(nonce, counter);
    memset(&nonce[8], 0, 4);
}

static void net_send_hello(void)
{
    uint8_t hello[NET_HELLO_SIZE];
    char    serial[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(serial, sizeof serial);
    rng_128_t random;
    get_rand_128(&random);
    memcpy(net_node_nonce, &random, NET_NONCE_SIZE);

    memcpy(hello, NET_MAGIC, 4);
    hello[4] = NET_LINK_VERSION;
    memcpy(&hello[5], serial, NET_SERIAL_SIZE);
    memcpy(&hello[5 + NET_SERIAL_SIZE], net_node_nonce, NET_NONCE_SIZE);
    memcpy(&hello[5 + NET_SERIAL_SIZE + NET_NONCE_SIZE], net_node_public, NET_PUBLIC_SIZE);
    if (tcp_write(net_pcb, hello, sizeof hello, TCP_WRITE_FLAG_COPY) != ERR_OK) {
        net_close("can't send the hello");
        return;
    }
    tcp_output(net_pcb);
    net_set_state(NET_HANDSHAKE);
}

static void net_consume(size_t count)
{
    net_rx_used = rx_buffer_consume(net_rx_buffer, net_rx_used, count);
}

// Opens one record from the receive buffer, takes it out and handles its
// frames. Returns 1 if it did, 0 if the record isn't all here yet (or a frame
// closed the link), or -1 if it's bad.
static int net_open_record(void)
{
    if (net_rx_used < 2) {
        return 0;
    }
    size_t length = le_rd16(net_rx_buffer);
    if (length < NET_TAG_SIZE || length > NET_RECORD_MAX) {
        snprintf(net_open_why, sizeof net_open_why,
                 "record %llu: bad length %u (%u buffered; last frame 0x%02x, %lu ms)",
                 (unsigned long long)net_rx_counter, (unsigned)length, (unsigned)net_rx_used,
                 net_last_frame_type, (unsigned long)net_last_frame_ms);
        printf("[net] %s\n", net_open_why);
        return -1;
    }
    if (net_rx_used < 2 + length) {
        return 0;
    }
    uint8_t nonce[12];
    net_nonce(net_rx_counter, nonce);
    size_t plain_length = length - NET_TAG_SIZE;
    if (mbedtls_chachapoly_auth_decrypt(&net_rx, plain_length, nonce, NULL, 0,
                                        &net_rx_buffer[2 + plain_length], &net_rx_buffer[2],
                                        net_plain) != 0) {
        // Skipped or repeated, or damaged? Try the neighbouring counters.
        const char *probe = "neither neighbour opens it";
        for (int delta = -1; delta <= 1; delta += 2) {
            if (delta < 0 && net_rx_counter == 0) {
                continue;
            }
            net_nonce(net_rx_counter + (uint64_t)(int64_t)delta, nonce);
            if (mbedtls_chachapoly_auth_decrypt(&net_rx, plain_length, nonce, NULL, 0,
                                                &net_rx_buffer[2 + plain_length],
                                                &net_rx_buffer[2], net_plain) == 0) {
                probe = delta > 0 ? "opens with the next counter" : "opens with the last counter";
            }
        }
        snprintf(net_open_why, sizeof net_open_why,
                 "record %llu: %u bytes failed its check, %s (%u buffered; last frame 0x%02x, %lu ms)",
                 (unsigned long long)net_rx_counter, (unsigned)length, probe,
                 (unsigned)net_rx_used, net_last_frame_type, (unsigned long)net_last_frame_ms);
        printf("[net] %s\n", net_open_why);
        return -1;
    }
    net_rx_counter++;
    // Take the record out before handling its frames. A handler that asks
    // the radio something (SYNC reads the signal strength) waits in the CYW43
    // driver's ioctl, which hands lwIP any packets that arrive meanwhile, so
    // net_on_receive() runs again from inside the handler. Left in the buffer,
    // the record was opened a second time with the next counter and failed
    // ("a frame failed to open", docs/ota.md). Its plaintext is in net_plain.
    net_consume(2 + length);

    size_t offset = 0;
    while (offset < plain_length) {
        offset += tunnel_reader_add(&net_reader, &net_plain[offset], plain_length - offset);
        tunnel_frame_t frame;
        while (tunnel_reader_next(&net_reader, &frame)) {
            if (frame.type == TUNNEL_TYPE_NET_SETUP || frame.type == TUNNEL_TYPE_WIFI_SETUP ||
                frame.type == TUNNEL_TYPE_WIFI_SCAN) {
                continue; // keys are only ever set over USB
            }
            uint32_t started = net_now_ms();
            net_dispatching  = true;
            tunnel_node_on_frame(&frame);
            net_dispatching  = false;
            uint32_t took       = net_now_ms() - started;
            net_last_frame_type = frame.type;
            net_last_frame_ms   = took;
            if (took > 50) {
                printf("[net] frame type 0x%02x took %lu ms\n", frame.type, (unsigned long)took);
            }
            if (net_state != NET_READY) {
                return 0; // the frame closed the link: the buffer is gone
            }
        }
    }
    net_record_ms = net_now_ms();
    return 1;
}

static void net_process_now(void)
{
    if (net_state == NET_HANDSHAKE) {
        if (net_rx_used < NET_ANSWER_SIZE) {
            return;
        }
        uint8_t slot = net_rx_buffer[NET_NONCE_SIZE + NET_PUBLIC_SIZE];
        if (!net_start_session(net_rx_buffer)) {
            char why[64];
            snprintf(why, sizeof why,
                     key_slots_link_key(&net_slots, slot) == NULL
                         ? "the service named key slot %u, not in use"
                         : "key exchange refused (bad service key?), slot %u",
                     slot);
            net_close(why);
            return;
        }
        net_consume(NET_ANSWER_SIZE);
        tunnel_reader_init(&net_reader);
        net_set_state(NET_READY);
        net_record_ms = net_now_ms();
        net_connections++;
        printf("[net] connected to the service (key slot %u)\n", net_slot);
    }
    while (net_state == NET_READY) {
        int opened = net_open_record();
        if (opened < 0) {
            net_close(net_open_why);
            return;
        }
        if (opened == 0) {
            return;
        }
    }
}

// Opens what has arrived. Not again from inside itself: a frame handler can
// lead to net_on_receive() (see net_open_record()), which then only adds to
// the buffer, and this call's loop opens what came.
static void net_process(void)
{
    static bool processing;
    if (processing) {
        return;
    }
    processing = true;
    net_process_now();
    processing = false;
}

// =============================================================================
// Input in batches (protocol/tunnel.md §22)
// =============================================================================

static bool net_input_link_free(void)
{
    return net_state == NET_READY && net_pending_length == 0 &&
           tcp_sndqueuelen(net_pcb) < NET_INPUT_SEGMENTS &&
           tcp_sndbuf(net_pcb) >= 2 + TUNNEL_OVERHEAD + INPUT_BATCH_MAX + NET_TAG_SIZE;
}

// Seals the batch in place in the packet it leaves in. One that can't be sent
// (no memory, no route) counts as lost on the way: it's sent again.
static void net_input_send_datagram(input_send_t send, size_t length)
{
    net_input_t *input  = net_input;
    size_t       total  = NET_INPUT_HEADER_SIZE + length + NET_TAG_SIZE;
    struct pbuf *packet = pbuf_alloc(PBUF_TRANSPORT, (u16_t)total, PBUF_RAM);
    if (packet == NULL) {
        return;
    }
    uint8_t *header = packet->payload;
    uint8_t *body   = &header[NET_INPUT_HEADER_SIZE];
    uint8_t  nonce[12];
    net_nonce(input->tx_counter, nonce);
    input->tx_counter++; // never again, whatever happens to this one
    memcpy(header, input->id, NET_INPUT_ID_SIZE);
    memcpy(&header[NET_INPUT_ID_SIZE], nonce, 8);
    input_queue_encode(&input->queue, send, body);
    if (mbedtls_chachapoly_encrypt_and_tag(&input->tx, length, nonce, header, NET_INPUT_HEADER_SIZE,
                                           body, body, &body[length]) == 0) {
        udp_sendto(input->pcb, packet, &net_pcb->remote_ip, input->port);
    }
    pbuf_free(packet);
}

static void net_input_on_timer(btstack_timer_source_t *timer);

// Has the timer look again in `ms`, unless it will sooner.
static void net_input_look_in(uint32_t ms)
{
    if (net_input_timed) {
        btstack_run_loop_remove_timer(&net_input_timer);
    }
    net_input_timed = ms != INPUT_NEVER_MS;
    if (net_input_timed) {
        btstack_run_loop_set_timer_handler(&net_input_timer, &net_input_on_timer);
        btstack_run_loop_set_timer(&net_input_timer, ms);
        btstack_run_loop_add_timer(&net_input_timer);
    }
}

// Sends what is to be sent now. Not from an lwIP callback: those can run in
// the middle of another frame being made (see net_open_record()); they have
// the timer do it.
static void net_input_pump(void)
{
    size_t       length;
    input_send_t send;
    while (net_input != NULL &&
           (send = input_queue_next(&net_input->queue, net_input_link_free(), net_now_ms(),
                                    &length)) != INPUT_SEND_NOTHING) {
        if (send == INPUT_SEND_LINK) {
            uint8_t *payload = tunnel_node_batch_buffer();
            input_queue_encode(&net_input->queue, send, payload);
            tunnel_node_send_message(TUNNEL_TYPE_INPUT_BATCH, payload, length);
        } else {
            net_input_send_datagram(send, length);
        }
        if (net_input == NULL) {
            return; // sending takes in what arrives, and that can close the link
        }
        input_queue_sent(&net_input->queue, send, net_now_ms());
    }
    if (net_input != NULL) {
        net_input_look_in(input_queue_due(&net_input->queue, net_now_ms()));
    }
}

static void net_input_on_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    net_input_timed = false;
    if (net_input == NULL || !net_input->on) {
        return;
    }
    input_road_t before = net_input->queue.road;
    input_queue_check(&net_input->queue, net_now_ms());
    if (before == INPUT_ROAD_UDP && net_input->queue.road == INPUT_ROAD_LINK) {
        printf("[net] input: no answer by UDP; over the link again\n");
    }
    net_input_pump();
}

// A confirmation from the service, or a message for a console's node. Anyone
// can send a datagram: one that isn't its, or is older than the last, is
// dropped.
static void net_input_on_answer(void *arg, struct udp_pcb *pcb, struct pbuf *p,
                                const ip_addr_t *from, u16_t from_port)
{
    (void)arg;
    (void)pcb;
    (void)from;
    (void)from_port;
    static uint8_t data[NET_INPUT_ANSWER_MAX];
    static uint8_t plain[NET_INPUT_PLAIN_MAX];
    const size_t   length = p->tot_len;
    bool           right  = length > NET_INPUT_HEADER_SIZE + NET_TAG_SIZE && length <= sizeof data;
    if (right) {
        pbuf_copy_partial(p, data, (u16_t)length, 0);
    }
    pbuf_free(p);
    if (!right || net_input == NULL || memcmp(data, net_input->id, NET_INPUT_ID_SIZE) != 0) {
        return;
    }
    uint64_t counter = le_rd64(&data[NET_INPUT_ID_SIZE]);
    uint8_t  nonce[12];
    size_t   plain_length = length - NET_INPUT_HEADER_SIZE - NET_TAG_SIZE;
    net_nonce(counter, nonce);
    if (counter < net_input->rx_counter ||
        mbedtls_chachapoly_auth_decrypt(&net_input->rx, plain_length, nonce, data,
                                        NET_INPUT_HEADER_SIZE,
                                        &data[NET_INPUT_HEADER_SIZE + plain_length],
                                        &data[NET_INPUT_HEADER_SIZE], plain) != 0) {
        return;
    }
    net_input->rx_counter = counter + 1;
    net_record_ms         = net_now_ms(); // the service is there, though the link may wait
    if (plain_length != NET_INPUT_CONFIRM_SIZE) {
#if BLUETEETH_CONSOLE_USB
        if (plain[0] == TUNNEL_TYPE_CONSOLE_INPUT) {
            console_node_on_input(&plain[1], plain_length - 1);
        }
#endif
        return;
    }
    input_road_t before   = net_input->queue.road;
    input_queue_confirmed(&net_input->queue, le_rd32(plain), net_now_ms());
    if (before != INPUT_ROAD_UDP && net_input->queue.road == INPUT_ROAD_UDP) {
        printf("[net] input goes by UDP\n");
    }
    net_input_look_in(input_queue_due(&net_input->queue, net_now_ms()));
}

// =============================================================================
// Callbacks (lwIP and the BTstack run loop; same async context)
// =============================================================================

// Sends the held-back record, if any. False while it still waits (or the
// link was closed).
static bool net_flush_pending(void)
{
    if (net_pending_length == 0) {
        return true;
    }
    if (net_pcb == NULL) {
        return false;
    }
    err_t err = tcp_write(net_pcb, net_record, net_pending_length, TCP_WRITE_FLAG_COPY);
    if (err == ERR_MEM) {
        return false; // still no memory: try again later
    }
    net_pending_length = 0;
    if (err != ERR_OK) {
        net_close("send failed");
        return false;
    }
    tcp_output(net_pcb);
    return true;
}

static err_t net_on_sent(void *arg, struct tcp_pcb *pcb, u16_t length)
{
    (void)arg;
    (void)pcb;
    (void)length;
    net_flush_pending();
    if (net_input != NULL && net_input->on && net_input->queue.used > 0 &&
        net_input->queue.road != INPUT_ROAD_UDP && net_input_link_free()) {
        net_input_look_in(0); // it may have waited for this
    }
    return net_pcb == NULL ? ERR_ABRT : ERR_OK;
}

static err_t net_on_receive(void *arg, struct tcp_pcb *pcb, struct pbuf *p, err_t err)
{
    (void)arg;
    if (p == NULL || err != ERR_OK) {
        if (p != NULL) {
            pbuf_free(p);
        }
        net_close("the service closed the connection");
        return ERR_ABRT;
    }
    // lwIP can hand over up to a whole TCP window at once (8 segments, more
    // than this buffer), for example after a lost segment is resent and the
    // queued ones follow. Take it a piece at a time, opening each record as it
    // completes; the buffer always has room for the largest record.
    uint16_t total  = p->tot_len;
    uint16_t offset = 0;
    while (offset < total) {
        size_t room = sizeof net_rx_buffer - net_rx_used;
        if (room == 0) {
            pbuf_free(p);
            net_close("receive buffer overflow");
            return ERR_ABRT;
        }
        uint16_t piece = (uint16_t)((size_t)(total - offset) < room ? (size_t)(total - offset) : room);
        pbuf_copy_partial(p, &net_rx_buffer[net_rx_used], piece, offset);
        net_rx_used += piece;
        offset = (uint16_t)(offset + piece);
        net_process();
        if (net_pcb == NULL) {
            pbuf_free(p);
            return ERR_ABRT; // closed while opening a record
        }
    }
    tcp_recved(pcb, total);
    pbuf_free(p);
    return ERR_OK;
}

static void net_on_error(void *arg, err_t err)
{
    (void)arg;
    net_pcb = NULL; // lwIP has freed it
    printf("[net] connection error %d\n", err);
    char why[32];
    snprintf(why, sizeof why, "connection error %d", err);
    if (net_state != NET_IDLE) {
        net_note(why);
    }
    net_close(NULL);
    net_failures++;
}

static err_t net_on_connected(void *arg, struct tcp_pcb *pcb, err_t err)
{
    (void)arg;
    (void)pcb;
    if (err != ERR_OK) {
        net_close("can't connect");
        return ERR_ABRT;
    }
    net_send_hello();
    return net_pcb == NULL ? ERR_ABRT : ERR_OK;
}

static void net_connect(void)
{
    ip_addr_t address;
    IP4_ADDR(ip_2_ip4(&address), net_setup[NET_KEY_SIZE], net_setup[NET_KEY_SIZE + 1],
             net_setup[NET_KEY_SIZE + 2], net_setup[NET_KEY_SIZE + 3]);
    uint16_t port = le_rd16(&net_setup[NET_KEY_SIZE + 4]);

    // The key pair first, so the hello and public key go out together the
    // moment the connection is up (the service allows 1 s for them).
    if (!net_make_ephemeral()) {
        net_note("can't make a key exchange key");
        net_failures++;
        net_next_try_ms = net_now_ms() + NET_RETRY_MS;
        return;
    }
    net_pcb = tcp_new_ip_type(IPADDR_TYPE_V4);
    if (net_pcb == NULL) {
        net_wipe_ephemeral();
        net_next_try_ms = net_now_ms() + NET_RETRY_MS;
        return;
    }
    tcp_nagle_disable(net_pcb); // frames are small and latency matters
    net_pcb->tos = NET_TOS_URGENT;
    tcp_arg(net_pcb, NULL);
    tcp_recv(net_pcb, net_on_receive);
    tcp_err(net_pcb, net_on_error);
    tcp_sent(net_pcb, net_on_sent);
    net_rx_used = 0;
    net_set_state(NET_CONNECTING);
    if (tcp_connect(net_pcb, &address, port, net_on_connected) != ERR_OK) {
        net_close("can't start connecting");
    }
}

// =============================================================================
// The service's beacon (protocol/tunnel.md §18)
// =============================================================================

// Whether a beacon could be acted on now: set up, listening, not on USB, and
// the link down for NET_LOOK_AFTER_MS. Anything else is dropped unchecked,
// so a working node does no work for beacons and can't be moved by one.
static bool net_looking(void)
{
    return net_configured && net_state != NET_READY && node_settings_find_service() &&
           !usb_link_service_present() && net_now_ms() - net_last_ready_ms >= NET_LOOK_AFTER_MS;
}

static void net_load_replay(void)
{
    uint8_t stored[NET_REPLAY_SIZE];
    memset(&net_replay, 0, sizeof net_replay);
    if (storage_get(NET_REPLAY_TAG, stored, sizeof stored) == (int)sizeof stored) {
        net_replay.any       = true;
        net_replay.timestamp = le_rd32(stored);
        memcpy(net_replay.nonce, &stored[4], BEACON_NONCE_SIZE);
    }
}

// Stores a moved address, and the beacon that moved it, once the last such
// write is NET_FLASH_GAP_MS old (flash wears; a move is used at once anyway).
static void net_store_move(void)
{
    uint32_t now = net_now_ms();
    if (!net_store_due || (net_stored_once && now - net_stored_ms < NET_FLASH_GAP_MS)) {
        return;
    }
    net_store_due   = false;
    net_stored_once = true;
    net_stored_ms   = now;
    uint8_t replay[NET_REPLAY_SIZE];
    le_wr32(replay, net_replay.timestamp);
    memcpy(&replay[4], net_replay.nonce, BEACON_NONCE_SIZE);
    // The record of a node set up before key slots also holds its old key:
    // kept, so older firmware still finds it (§20).
    uint8_t record[NET_SETUP_SIZE] = {0};
    storage_get(NET_TAG, record, sizeof record);
    memcpy(&record[NET_KEY_SIZE], &net_setup[NET_KEY_SIZE], NET_SETUP_SIZE - NET_KEY_SIZE);
    if (!storage_set(NET_TAG, record, sizeof record) ||
        !storage_set(NET_REPLAY_TAG, replay, sizeof replay)) {
        printf("[net] can't store the service's new address (used until restart)\n");
    }
    net_kx_wipe(record, sizeof record);
}

// Checks a beacon's tag against our serial and the link key of the slot it
// names, which must be in use: version 2 (§20.3), or version 1 against slot 0
// (§18 rule 2).
static bool net_beacon_verified(const uint8_t *data, const beacon_t *beacon)
{
    const uint8_t *link_key = key_slots_link_key(&net_slots, beacon->slot);
    if (link_key == NULL) {
        return false;
    }
    const char *label = beacon->version == BEACON_VERSION_2 ? BEACON_KEY_LABEL_2 : BEACON_KEY_LABEL;
    char        serial[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(serial, sizeof serial);
    uint8_t              beacon_key[NET_KX_SIZE];
    uint8_t              input[BEACON_MAC_INPUT_SIZE_2];
    uint8_t              mac[NET_KX_SIZE];
    const uint8_t *const parts[1] = {input};
    const size_t         length   = beacon_mac_input(serial, data, beacon->version, input);
    bool                 ok       = net_kx_hmac(link_key, label, NULL, NULL, 0, beacon_key) &&
                                    net_kx_hmac(beacon_key, "", parts, &length, 1, mac) &&
                                    beacon_tag_matches(beacon, mac);
    net_kx_wipe(beacon_key, sizeof beacon_key);
    net_kx_wipe(mac, sizeof mac);
    return ok;
}

// The service is at another address: use it now, store it when allowed.
static void net_move(const beacon_t *beacon)
{
    memcpy(&net_setup[NET_KEY_SIZE], beacon->address, 4);
    le_wr16(&net_setup[NET_KEY_SIZE + 4], beacon->port);
    printf("[net] service moved to %u.%u.%u.%u:%u\n", beacon->address[0], beacon->address[1],
           beacon->address[2], beacon->address[3], (unsigned)beacon->port);
    net_moves++;
    net_store_due = true;
    net_store_move();
    net_close(NULL); // a connection attempt to the old address, if any
    net_next_try_ms = net_now_ms();
}

// Counts one well-formed datagram from `from` against the budgets (rule 4).
// False: over a budget, dropped unchecked.
static bool net_beacon_budget(const ip_addr_t *from)
{
    uint32_t now = net_now_ms();
    if (now - net_check_second_ms >= 1000) {
        net_check_second_ms = now;
        net_checks          = 0;
        net_sources         = 0;
    }
    if (net_checks >= NET_BEACON_CHECKS) {
        return false; // a flood: the rest of this second is dropped unchecked
    }
    // Only for rate limiting: the source address isn't authenticated.
    uint32_t source = from != NULL && IP_IS_V4(from) ? ip4_addr_get_u32(ip_2_ip4(from)) : 0;
    int      i      = 0;
    while (i < net_sources && net_source_address[i] != source) {
        i++;
    }
    if (i == net_sources && net_sources < NET_BEACON_SOURCES) {
        net_source_address[i] = source;
        net_source_checks[i]  = 0;
        net_sources++;
    }
    if (i < net_sources) {
        if (net_source_checks[i] >= NET_BEACON_PER_SOURCE) {
            return false; // one sender's flood doesn't use up the rest
        }
        net_source_checks[i]++;
    }
    net_checks++;
    return true;
}

static void net_on_beacon(void *arg, struct udp_pcb *pcb, struct pbuf *p, const ip_addr_t *from,
                          u16_t from_port)
{
    (void)arg;
    (void)pcb;
    (void)from_port;
    uint8_t data[BEACON_MAX_SIZE];
    size_t  length = p->tot_len;
    if (length == BEACON_SIZE || length == BEACON_SIZE_2) {
        pbuf_copy_partial(p, data, (u16_t)length, 0);
    }
    pbuf_free(p);
    if (!net_looking()) {
        return;
    }
    beacon_t beacon;
    if ((length != BEACON_SIZE && length != BEACON_SIZE_2) || !beacon_parse(data, length, &beacon)) {
        net_beacons_refused++; // costs nothing to refuse: not counted
        return;
    }
    if (!net_beacon_budget(from)) {
        return;
    }
    // No limit on how far ahead it's dated: with one, an old beacon replayed
    // after a restart kept the genuine ones out (§18 rule 3).
    if (!net_beacon_verified(data, &beacon) || !beacon_fresh(&net_replay, &beacon)) {
        net_beacons_refused++;
        return;
    }
    beacon_accept(&net_replay, &beacon);
    net_beacons_accepted++;
    uint16_t port = le_rd16(&net_setup[NET_KEY_SIZE + 4]);
    if (memcmp(&net_setup[NET_KEY_SIZE], beacon.address, 4) != 0 || port != beacon.port) {
        net_move(&beacon);
    }
}

// Opens or closes the UDP socket to match key 0x0B (from the timer: lwIP's
// context).
static void net_beacon_listen(void)
{
    bool want = net_configured && node_settings_find_service();
    if (want && net_beacon_pcb == NULL) {
        struct udp_pcb *pcb = udp_new_ip_type(IPADDR_TYPE_V4);
        if (pcb == NULL) {
            return; // tried again next tick
        }
        if (udp_bind(pcb, IP4_ADDR_ANY, BEACON_PORT) != ERR_OK) {
            udp_remove(pcb);
            return;
        }
        udp_recv(pcb, net_on_beacon, NULL);
        net_beacon_pcb = pcb;
    } else if (!want && net_beacon_pcb != NULL) {
        udp_remove(net_beacon_pcb);
        net_beacon_pcb = NULL;
    }
}

static void net_on_timer(btstack_timer_source_t *timer)
{
    bool wifi_up = wifi_sta_link_up();
    bool on_usb  = usb_link_service_present();
    uint32_t now = net_now_ms();

    if (!wifi_up) {
        // The wait for beacons starts once the node could have called the
        // address it has: else another server's beacon, heard as Wi-Fi comes
        // up, takes it before it has tried its home server.
        net_last_ready_ms = now;
    }
    if (net_state == NET_READY) {
        net_flush_pending();
    }
    if (net_state != NET_IDLE) {
        if (net_state == NET_READY && now - net_record_ms > NET_SILENCE_MS) {
            net_close("nothing from the service for 5 s");
        } else if (on_usb) {
            net_close("the service is on USB");
        } else if (!wifi_up) {
            net_close("Wi-Fi down");
        } else if (net_state != NET_READY &&
                   now - net_state_since_ms >
                       (net_quick() ? NET_QUICK_CONNECT_MS : NET_HANDSHAKE_MS)) {
            net_close(net_state == NET_CONNECTING ? "can't reach the service"
                                                  : "no answer from the service");
        }
    } else if (net_configured && wifi_up && !on_usb && (int32_t)(now - net_next_try_ms) >= 0) {
        net_connect();
    }
    radio_rest_check(on_usb || net_state == NET_READY);
    net_beacon_listen();
    net_store_move();
    btstack_run_loop_set_timer(timer,
                               net_configured && net_quick() ? NET_QUICK_CHECK_MS : NET_CHECK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void net_link_init(void)
{
    net_configured = net_load();
    if (net_configured) {
        net_load_replay();
    }
    net_set_state(NET_IDLE);
    net_last_ready_ms = net_now_ms(); // down since start-up
    btstack_run_loop_set_timer_handler(&net_timer, &net_on_timer);
    btstack_run_loop_set_timer(&net_timer, NET_CHECK_MS);
    btstack_run_loop_add_timer(&net_timer);
}

bool net_link_setup(const uint8_t *payload, size_t length)
{
    if (length != NET_SETUP_SIZE && length != NET_SETUP_SLOT_SIZE) {
        return false;
    }
    // The slot: the 104-byte form names it and its signing key; the 38-byte
    // form is slot 0, keeping slot 0's signing key (the built-in one if none).
    uint8_t set[KEY_SLOT_SET_SIZE];
    set[0] = length == NET_SETUP_SLOT_SIZE ? payload[NET_SETUP_SIZE] : 0;
    memcpy(&set[1], payload, NET_KEY_SIZE);
    const uint8_t *signing = length == NET_SETUP_SLOT_SIZE ? &payload[NET_SETUP_SIZE + 1]
                             : key_slots_signing_key(&net_slots, 0) != NULL
                                 ? key_slots_signing_key(&net_slots, 0)
                                 : FW_SIGNING_PUBLIC_KEY;
    memcpy(&set[1 + NET_KEY_SIZE], signing, KEY_SLOT_PUBLIC_SIZE);
    key_slot_t planned;
    uint8_t    which = 0;
    bool       ok    = key_slots_plan_set(&net_slots, KEY_SLOT_BY_USB, set, sizeof set, &planned,
                                          &which) == KEY_SLOT_DONE;
    net_kx_wipe(set, sizeof set);
    // The address record keeps no key (zeros where the old key was).
    uint8_t address[NET_SETUP_SIZE] = {0};
    memcpy(&address[NET_KEY_SIZE], &payload[NET_KEY_SIZE], NET_SETUP_SIZE - NET_KEY_SIZE);
    if (!ok || !net_store_slot(which, &planned) || !storage_set(NET_TAG, address, sizeof address)) {
        net_kx_wipe(&planned, sizeof planned);
        return false;
    }
    key_slots_commit(&net_slots, which, &planned);
    memcpy(net_setup, address, NET_SETUP_SIZE);
    net_configured = true;
    printf("[net] set up over USB: key slot %u, service %u.%u.%u.%u\n", which, address[NET_KEY_SIZE],
           address[NET_KEY_SIZE + 1], address[NET_KEY_SIZE + 2], address[NET_KEY_SIZE + 3]);
    // A new setup forgets beacons: the next service's clock may be behind.
    storage_delete(NET_REPLAY_TAG);
    memset(&net_replay, 0, sizeof net_replay);
    net_store_due = false;
    net_close(NULL); // a new key: any old connection is stale
    net_next_try_ms = net_now_ms();
    return true;
}

bool net_link_take_report(char *text, size_t size)
{
    if (net_unreported == 0) {
        return false;
    }
    if (net_unreported == 1) {
        snprintf(text, size, "Wi-Fi link: closed %lu s after start: %s",
                 (unsigned long)(net_last_why_ms / 1000), net_last_why);
    } else {
        snprintf(text, size,
                 "Wi-Fi link: %lu failures since the last report; first %lu s after start: %s; "
                 "last %lu s after start: %s",
                 (unsigned long)net_unreported, (unsigned long)(net_first_why_ms / 1000), net_first_why,
                 (unsigned long)(net_last_why_ms / 1000), net_last_why);
    }
    net_unreported = 0;
    return true;
}

uint8_t net_link_state(void)
{
    return (uint8_t)net_state;
}

bool net_link_ready(void)
{
    return net_state == NET_READY;
}

bool net_link_configured(void)
{
    return net_configured;
}

bool net_link_send(const uint8_t *frame, size_t length)
{
    if (net_state != NET_READY || length > TUNNEL_MAX_FRAME || !net_flush_pending()) {
        return false;
    }
    size_t record_length = length + NET_TAG_SIZE;
    // The link is backed up (no buffer or too many queued segments): drop
    // this frame, as USB does when full. Never a reason to close.
    if (tcp_sndbuf(net_pcb) < 2 + record_length || tcp_sndqueuelen(net_pcb) + 2 >= TCP_SND_QUEUELEN) {
        return false;
    }
    uint8_t nonce[12];
    net_nonce(net_tx_counter, nonce);
    le_wr16(net_record, (uint16_t)record_length);
    if (mbedtls_chachapoly_encrypt_and_tag(&net_tx, length, nonce, NULL, 0, frame, &net_record[2],
                                           &net_record[2 + length]) != 0) {
        return false;
    }
    net_tx_counter++;
    err_t err = tcp_write(net_pcb, net_record, 2 + record_length, TCP_WRITE_FLAG_COPY);
    if (err == ERR_MEM) {
        // Out of memory for now: hold this record (its counter is spent)
        // and send it first once memory frees up. This frame counts as sent.
        net_pending_length = 2 + record_length;
        return true;
    }
    if (err != ERR_OK) {
        net_close("send failed");
        return false;
    }
    tcp_output(net_pcb);
    return true;
}

void net_link_offer_input(uint16_t port)
{
    if (net_input == NULL || net_input->on || !net_dispatching) {
        return; // over USB, or asked twice
    }
    if (port != 0) {
        net_input->pcb = udp_new_ip_type(IPADDR_TYPE_V4);
        if (net_input->pcb != NULL && udp_bind(net_input->pcb, IP4_ADDR_ANY, 0) == ERR_OK) {
            net_input->pcb->tos = NET_TOS_URGENT;
            net_input->port     = port;
            udp_recv(net_input->pcb, net_input_on_answer, NULL);
        }
    }
    input_queue_init(&net_input->queue, net_input->port != 0, net_now_ms());
    net_input->on = true;
    net_input_pump();
}

bool net_link_input(uint8_t dev, uint8_t generation, bool replaces, uint32_t timestamp,
                    const uint8_t *report, uint16_t length)
{
    if (net_state != NET_READY || net_input == NULL || !net_input->on ||
        !input_queue_add(&net_input->queue, dev, generation, replaces, timestamp, report, length,
                         net_now_ms())) {
        return false;
    }
    net_input_pump();
    return true;
}

bool net_link_frame_from_wifi(void)
{
    return net_dispatching;
}

uint8_t net_link_slot(void)
{
    return net_state == NET_READY ? net_slot : KEY_SLOT_BY_USB;
}

void net_link_slots_report(uint8_t link_slot, uint8_t out[KEY_SLOTS_REPORT_SIZE])
{
    key_slots_report(&net_slots, link_slot, out);
}

const uint8_t *net_link_signing_key(uint8_t slot)
{
    if (!key_slots_any_in_use(&net_slots)) {
        return FW_SIGNING_PUBLIC_KEY; // never set up: the built-in key (§20)
    }
    return key_slots_signing_key(&net_slots, slot);
}

// Stores and applies a planned slot change; the status for SLOT_RESULT.
static key_slot_status_t net_apply_slot(key_slot_status_t status, uint8_t which,
                                        key_slot_t *planned, uint32_t *counter)
{
    if (status == KEY_SLOT_DONE && !net_store_slot(which, planned)) {
        status = KEY_SLOT_STORE_FAILED;
    }
    if (status == KEY_SLOT_DONE) {
        key_slots_commit(&net_slots, which, planned);
        net_configured = key_slots_any_in_use(&net_slots) &&
                         (net_setup[NET_KEY_SIZE] != 0 || net_setup[NET_KEY_SIZE + 4] != 0 ||
                          net_setup[NET_KEY_SIZE + 5] != 0);
    }
    net_kx_wipe(planned, sizeof *planned);
    *counter = which < KEY_SLOTS ? net_slots.slot[which].counter : 0;
    return status;
}

key_slot_status_t net_link_slot_set(uint8_t by, const uint8_t *payload, size_t length,
                                    uint8_t *which, uint32_t *counter)
{
    key_slot_t planned;
    *which = 0xFF;
    key_slot_status_t status = key_slots_plan_set(&net_slots, by, payload, length, &planned, which);
    return net_apply_slot(status, *which, &planned, counter);
}

key_slot_status_t net_link_slot_disable(uint8_t by, const uint8_t *payload, size_t length,
                                        uint8_t *which, uint32_t *counter)
{
    key_slot_t planned;
    *which = 0xFF;
    key_slot_status_t status =
        key_slots_plan_disable(&net_slots, by, payload, length, &planned, which);
    return net_apply_slot(status, *which, &planned, counter);
}

void net_link_slot_changed(uint8_t which)
{
    // The open link's own slot changed: its session keys still work, but
    // reconnect so the link uses the slot as it is now (§20.4).
    if (net_state == NET_READY && which == net_slot) {
        net_close("this link's key slot changed");
        net_next_try_ms = net_now_ms();
    }
}

void net_link_print_status(void)
{
    static const char *const names[] = {"idle", "connecting", "handshake", "connected"};
    if (!net_configured) {
        printf("net: not set up (the service sets it up over USB)\n");
        return;
    }
    printf("net: service %u.%u.%u.%u:%u, %s; %lu connection(s), %lu failure(s)\n",
           net_setup[NET_KEY_SIZE], net_setup[NET_KEY_SIZE + 1], net_setup[NET_KEY_SIZE + 2],
           net_setup[NET_KEY_SIZE + 3], (unsigned)le_rd16(&net_setup[NET_KEY_SIZE + 4]),
           names[net_state], (unsigned long)net_connections, (unsigned long)net_failures);
    printf("net: link version %d; last key exchange %lu ms (X25519: %lu us key pair, %lu us "
           "shared)\n",
           NET_LINK_VERSION, (unsigned long)((net_kx_public_us + net_kx_shared_us + 500) / 1000),
           (unsigned long)net_kx_public_us, (unsigned long)net_kx_shared_us);
    if (net_input != NULL && net_input->on) {
        static const char *const roads[] = {"over the link", "over the link, moving to UDP", "by UDP"};
        printf("net: input %s; %lu change(s) of road, %lu report(s) let go, %u bytes waiting\n",
               roads[net_input->queue.road], (unsigned long)net_input->queue.moves,
               (unsigned long)net_input->queue.let_go, (unsigned)net_input->queue.used);
    }
    printf("net: key slots:");
    for (int i = 0; i < KEY_SLOTS; i++) {
        static const char marks[] = {'-', 'U', 'X'};
        printf(" %d%c", i, marks[net_slots.slot[i].state % 3]);
    }
    printf(" (U in use, X disabled); this link: ");
    if (net_state == NET_READY) {
        printf("slot %u\n", net_slot);
    } else {
        printf("none\n");
    }
    printf("net: beacons %s%s; %lu accepted, %lu moved it, %lu refused\n",
           node_settings_find_service() ? "on" : "off",
           net_looking() ? " (listening: the link is down)" : "",
           (unsigned long)net_beacons_accepted, (unsigned long)net_moves,
           (unsigned long)net_beacons_refused);
}
