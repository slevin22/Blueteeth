/*
 * The tunnel over Wi-Fi. See net_link.h and protocol/tunnel.md §8.
 */

// =============================================================================
// Includes
// =============================================================================

#include "net_link.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "btstack_tlv.h"
#include "lwip/ip4_addr.h"
#include "lwip/tcp.h"
#include "mbedtls/chachapoly.h"
#include "mbedtls/md.h"
#include "pico/cyw43_arch.h"
#include "pico/rand.h"
#include "pico/unique_id.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"
#include "usb_link.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    NET_KEY_SIZE      = 32,
    NET_NONCE_SIZE    = 16,
    NET_TAG_SIZE      = 16,
    NET_SERIAL_SIZE   = 16, // the board ID in hex, as the USB serial number
    NET_HELLO_SIZE    = 4 + 1 + NET_SERIAL_SIZE + NET_NONCE_SIZE,
    NET_SETUP_SIZE    = NET_KEY_SIZE + 4 + 2,
    NET_RECORD_MAX    = TUNNEL_MAX_FRAME + NET_TAG_SIZE,
    NET_RX_SIZE       = 2 * (2 + NET_RECORD_MAX),
    NET_CHECK_MS      = 1000,
    NET_RETRY_MS      = 3000, // wait between connection attempts
    NET_HANDSHAKE_MS  = 5000, // give up on a connection that doesn't finish
    NET_PROTOCOL      = 1,
};

static const uint8_t NET_MAGIC[4] = {'R', 'M', 'B', 'A'};

// Our TLV tag for the key and the service's address ("Roamba NET").
#define NET_TAG (((uint32_t)'R' << 24) | ((uint32_t)'N' << 16) | ((uint32_t)'E' << 8) | 'T')

// =============================================================================
// Types
// =============================================================================

typedef enum {
    NET_IDLE,       // no connection
    NET_CONNECTING, // TCP connecting
    NET_HANDSHAKE,  // hello sent, waiting for the service's nonce
    NET_READY,      // sealed frames both ways
} net_state_t;

// =============================================================================
// State
// =============================================================================

static uint8_t                net_setup[NET_SETUP_SIZE]; // key, IPv4, port (LE)
static bool                   net_configured;
static net_state_t            net_state;
static struct tcp_pcb        *net_pcb;
static uint32_t               net_next_try_ms;
static uint32_t               net_state_since_ms;
static uint8_t                net_node_nonce[NET_NONCE_SIZE];
static mbedtls_chachapoly_context net_tx;
static mbedtls_chachapoly_context net_rx;
static uint64_t               net_tx_counter;
static uint64_t               net_rx_counter;
static uint8_t                net_rx_buffer[NET_RX_SIZE];

// Why the link last closed, kept until the service hears about it (LOG at
// the next SYNC, over USB or Wi-Fi): a node that drops off Wi-Fi can't say
// why at the time.
static char     net_first_why[56];
static char     net_last_why[56];
static uint32_t net_first_why_ms;
static uint32_t net_last_why_ms;
static uint32_t net_unreported;
static size_t                 net_rx_used;
static uint8_t                net_plain[TUNNEL_MAX_FRAME];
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

// =============================================================================
// Helpers
// =============================================================================

static uint32_t net_now_ms(void)
{
    return btstack_run_loop_get_time_ms();
}

static void net_set_state(net_state_t state)
{
    bool changed       = net_state != state;
    net_state          = state;
    net_state_since_ms = net_now_ms();
    if (changed) {
        tunnel_node_wifi_changed();
    }
}

static bool net_load(void)
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    return tlv != NULL && tlv->get_tag(context, NET_TAG, net_setup, sizeof net_setup) ==
                              (int)sizeof net_setup;
}

static void net_wipe_keys(void)
{
    mbedtls_chachapoly_free(&net_tx);
    mbedtls_chachapoly_free(&net_rx);
    net_tx_counter = 0;
    net_rx_counter = 0;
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
    net_next_try_ms = net_now_ms() + NET_RETRY_MS;
}

// HMAC-SHA256(key, label || node nonce || service nonce).
static bool net_derive(const char *label, const uint8_t *service_nonce, uint8_t out[32])
{
    const mbedtls_md_info_t *sha256 = mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
    mbedtls_md_context_t     md;
    mbedtls_md_init(&md);
    bool ok = mbedtls_md_setup(&md, sha256, 1) == 0 &&
              mbedtls_md_hmac_starts(&md, net_setup, NET_KEY_SIZE) == 0 &&
              mbedtls_md_hmac_update(&md, (const uint8_t *)label, strlen(label)) == 0 &&
              mbedtls_md_hmac_update(&md, net_node_nonce, NET_NONCE_SIZE) == 0 &&
              mbedtls_md_hmac_update(&md, service_nonce, NET_NONCE_SIZE) == 0 &&
              mbedtls_md_hmac_finish(&md, out) == 0;
    mbedtls_md_free(&md);
    return ok;
}

static bool net_start_session(const uint8_t *service_nonce)
{
    uint8_t key[32];
    mbedtls_chachapoly_init(&net_tx);
    mbedtls_chachapoly_init(&net_rx);
    bool ok = net_derive("roamba n2s", service_nonce, key) &&
              mbedtls_chachapoly_setkey(&net_tx, key) == 0 &&
              net_derive("roamba s2n", service_nonce, key) &&
              mbedtls_chachapoly_setkey(&net_rx, key) == 0;
    memset(key, 0, sizeof key);
    net_tx_counter = 0;
    net_rx_counter = 0;
    return ok;
}

// The 96-bit nonce: the record counter (LE) then four zero bytes.
static void net_nonce(uint64_t counter, uint8_t nonce[12])
{
    for (int i = 0; i < 8; i++) {
        nonce[i] = (uint8_t)(counter >> (8 * i));
    }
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
    hello[4] = NET_PROTOCOL;
    memcpy(&hello[5], serial, NET_SERIAL_SIZE);
    memcpy(&hello[5 + NET_SERIAL_SIZE], net_node_nonce, NET_NONCE_SIZE);
    if (tcp_write(net_pcb, hello, sizeof hello, TCP_WRITE_FLAG_COPY) != ERR_OK) {
        net_close("can't send the hello");
        return;
    }
    tcp_output(net_pcb);
    net_set_state(NET_HANDSHAKE);
}

// Opens one record from the receive buffer. Returns its total size, 0 if it
// isn't all here yet, or -1 if it's bad.
static int net_open_record(void)
{
    if (net_rx_used < 2) {
        return 0;
    }
    size_t length = (size_t)net_rx_buffer[0] | ((size_t)net_rx_buffer[1] << 8);
    if (length < NET_TAG_SIZE || length > NET_RECORD_MAX) {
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
        return -1;
    }
    net_rx_counter++;

    size_t offset = 0;
    while (offset < plain_length) {
        offset += tunnel_reader_add(&net_reader, &net_plain[offset], plain_length - offset);
        tunnel_frame_t frame;
        while (tunnel_reader_next(&net_reader, &frame)) {
            if (frame.type == TUNNEL_TYPE_NET_SETUP || frame.type == TUNNEL_TYPE_WIFI_SETUP ||
                frame.type == TUNNEL_TYPE_WIFI_SCAN) {
                continue; // keys are only ever set over USB
            }
            tunnel_node_on_frame(&frame);
        }
    }
    return (int)(2 + length);
}

static void net_consume(size_t count)
{
    memmove(net_rx_buffer, &net_rx_buffer[count], net_rx_used - count);
    net_rx_used -= count;
}

static void net_process(void)
{
    if (net_state == NET_HANDSHAKE) {
        if (net_rx_used < NET_NONCE_SIZE) {
            return;
        }
        if (!net_start_session(net_rx_buffer)) {
            net_close("can't make session keys");
            return;
        }
        net_consume(NET_NONCE_SIZE);
        tunnel_reader_init(&net_reader);
        net_set_state(NET_READY);
        net_connections++;
        printf("[net] connected to the service\n");
    }
    while (net_state == NET_READY) {
        int size = net_open_record();
        if (size < 0) {
            net_close("a frame failed to open (wrong key?)");
            return;
        }
        if (size == 0) {
            return;
        }
        net_consume((size_t)size);
    }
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
    uint16_t port = (uint16_t)(net_setup[NET_KEY_SIZE + 4] | (net_setup[NET_KEY_SIZE + 5] << 8));

    net_pcb = tcp_new_ip_type(IPADDR_TYPE_V4);
    if (net_pcb == NULL) {
        net_next_try_ms = net_now_ms() + NET_RETRY_MS;
        return;
    }
    tcp_nagle_disable(net_pcb); // frames are small and latency matters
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

static void net_on_timer(btstack_timer_source_t *timer)
{
    bool wifi_up = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA) == CYW43_LINK_UP;
    bool on_usb  = usb_link_service_present();
    uint32_t now = net_now_ms();

    if (net_state == NET_READY) {
        net_flush_pending();
    }
    if (net_state != NET_IDLE) {
        if (on_usb) {
            net_close("the service is on USB");
        } else if (!wifi_up) {
            net_close("Wi-Fi down");
        } else if (net_state != NET_READY && now - net_state_since_ms > NET_HANDSHAKE_MS) {
            net_close("no answer from the service");
        }
    } else if (net_configured && wifi_up && !on_usb && (int32_t)(now - net_next_try_ms) >= 0) {
        net_connect();
    }
    btstack_run_loop_set_timer(timer, NET_CHECK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void net_link_init(void)
{
    net_configured = net_load();
    net_set_state(NET_IDLE);
    btstack_run_loop_set_timer_handler(&net_timer, &net_on_timer);
    btstack_run_loop_set_timer(&net_timer, NET_CHECK_MS);
    btstack_run_loop_add_timer(&net_timer);
}

bool net_link_setup(const uint8_t *payload, size_t length)
{
    if (length != NET_SETUP_SIZE) {
        return false;
    }
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv == NULL || tlv->store_tag(context, NET_TAG, payload, NET_SETUP_SIZE) != 0) {
        return false;
    }
    memcpy(net_setup, payload, NET_SETUP_SIZE);
    net_configured = true;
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
    net_record[0] = (uint8_t)record_length;
    net_record[1] = (uint8_t)(record_length >> 8);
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

void net_link_print_status(void)
{
    static const char *const names[] = {"idle", "connecting", "handshake", "connected"};
    if (!net_configured) {
        printf("net: not set up (the service sets it up over USB)\n");
        return;
    }
    printf("net: service %u.%u.%u.%u:%u, %s; %lu connection(s), %lu failure(s)\n",
           net_setup[NET_KEY_SIZE], net_setup[NET_KEY_SIZE + 1], net_setup[NET_KEY_SIZE + 2],
           net_setup[NET_KEY_SIZE + 3],
           (unsigned)(net_setup[NET_KEY_SIZE + 4] | (net_setup[NET_KEY_SIZE + 5] << 8)),
           names[net_state], (unsigned long)net_connections, (unsigned long)net_failures);
}
