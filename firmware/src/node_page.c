/*
 * The node's own web pages. See node_page.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "node_page.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "lwip/ip4_addr.h"
#include "lwip/netif.h"
#include "lwip/tcp.h"
#include "net_link.h"
#include "node_settings.h"
#include "pico/cyw43_arch.h"
#include "pico/rand.h"
#include "pico/time.h"
#include "pico/unique_id.h"
#include "radio.h"
#include "report_log.h"
#include "setup_net.h"
#include "setup_password.h"
#include "tunnel_node.h"
#include "usb_link.h"
#include "web_text.h"
#include "wifi.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PAGE_PORT          = 80,
    PAGE_CONNECTIONS   = 2,
    PAGE_REQUEST_MAX   = 2048, // headers and the setup form; more is refused
    // The setup page drops networks until it fits; the status page is smaller.
    PAGE_OUT_MAX       = 6144,
    PAGE_POLL_TICKS    = 2,    // lwIP's poll: every 2 × 500 ms
    PAGE_IDLE_MS       = 5000, // a request must be complete by then
    PAGE_SEND_MS       = 10000, // ...and the answer acknowledged by then
    PAGE_DEVICES       = NODE_SETTINGS_MAX_DEVICES,

    SETUP_MINUTES      = 10,
    SETUP_CHECK_MS     = 1000,
    SETUP_JOIN_DELAY_MS = 1500, // lets the "Saved" page reach the phone
};

typedef enum {
    SETUP_OFF,
    SETUP_SCANNING, // looking for networks before the access point opens
    SETUP_OPEN,     // the access point is on
    SETUP_JOINING,  // the form was taken; closing shortly
} setup_state_t;

// =============================================================================
// State
// =============================================================================

typedef struct {
    struct tcp_pcb *pcb;
    uint32_t        number; // which connection this is: entries are used again
    uint32_t        opened_ms;
    uint32_t        answered_ms; // 0 until the answer is written
    bool            waiting;     // a whole request, waiting for page_out
    bool            too_large;   // answered 413
    size_t          used;
    char            request[PAGE_REQUEST_MAX];
} page_connection_t;

static struct tcp_pcb   *page_listener;
static page_connection_t page_connections[PAGE_CONNECTIONS];
static char              page_out[PAGE_OUT_MAX];
static page_connection_t *page_out_owner; // whose answer page_out holds until acknowledged
static uint32_t           page_served;    // pages answered since start
static uint32_t           page_accepted;  // connections taken since start

static setup_state_t          setup_state;
static uint32_t               setup_until_ms;
static btstack_timer_source_t setup_timer;
static char                   setup_token[WEB_TOKEN_LENGTH + 1];
static char                   setup_ssid[WEB_MAX_SSID + 1];
static char                   setup_password[WEB_MAX_PASSWORD + 1]; // until joining; then wiped

static err_t page_on_accept(void *arg, struct tcp_pcb *pcb, err_t err);

// =============================================================================
// Helpers
// =============================================================================

static uint32_t page_now_ms(void)
{
    return to_ms_since_boot(get_absolute_time());
}

// The board's serial, last 4 hex digits.
static void page_serial4(char out[5])
{
    char id[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(id, sizeof id);
    size_t length = strlen(id);
    memcpy(out, &id[length - 4], 4);
    out[4] = '\0';
}

static struct netif *page_ap_netif(void)
{
    return wifi_ap_netif();
}

// page_out is free again once `c` no longer needs it.
static void page_release(page_connection_t *c)
{
    if (page_out_owner == c) {
        page_out_owner = NULL;
        memset(page_out, 0, sizeof page_out);
    }
    c->waiting = false;
}

// Returns ERR_ABRT if the connection was aborted (a callback must then
// return that), else ERR_OK.
static err_t page_close(page_connection_t *c, bool abort)
{
    if (c->pcb == NULL) {
        return ERR_OK;
    }
    struct tcp_pcb *pcb = c->pcb;
    c->pcb              = NULL;
    tcp_arg(pcb, NULL);
    tcp_recv(pcb, NULL);
    tcp_sent(pcb, NULL);
    tcp_err(pcb, NULL);
    tcp_poll(pcb, NULL, 0);
    memset(c->request, 0, c->used); // a form may hold a password
    c->used = 0;
    page_release(c);
    if (abort || tcp_close(pcb) != ERR_OK) {
        tcp_abort(pcb);
        return ERR_ABRT;
    }
    return ERR_OK;
}

// Whether `pcb` came in through the setup access point.
static bool page_on_ap(const struct tcp_pcb *pcb)
{
    if (setup_state == SETUP_OFF || !netif_is_up(page_ap_netif())) {
        return false;
    }
    return ip_addr_get_ip4_u32(&pcb->local_ip) == ip4_addr_get_u32(netif_ip4_addr(page_ap_netif()));
}

// Opens or closes the listener: wanted for the status page or setup.
static void page_listen_update(void)
{
    bool want = node_settings_status_page() || setup_state != SETUP_OFF;
    if (want && page_listener == NULL) {
        struct tcp_pcb *pcb = tcp_new_ip_type(IPADDR_TYPE_V4);
        if (pcb == NULL) {
            printf("[page] can't open port %d: out of memory\n", PAGE_PORT);
            return;
        }
        if (tcp_bind(pcb, IP_ANY_TYPE, PAGE_PORT) != ERR_OK) {
            tcp_abort(pcb);
            printf("[page] can't open port %d\n", PAGE_PORT);
            return;
        }
        page_listener = tcp_listen_with_backlog(pcb, PAGE_CONNECTIONS);
        if (page_listener == NULL) {
            tcp_abort(pcb);
            return;
        }
        tcp_accept(page_listener, page_on_accept);
    } else if (!want && page_listener != NULL) {
        tcp_close(page_listener);
        page_listener = NULL;
        for (int i = 0; i < PAGE_CONNECTIONS; i++) {
            page_close(&page_connections[i], true);
        }
    }
}

// =============================================================================
// Pages
// =============================================================================

static const char *page_link_text(void)
{
    if (usb_link_service_present()) {
        return "USB";
    }
    if (net_link_ready()) {
        return "Wi-Fi";
    }
    if (!net_link_configured()) {
        return "Offline: not linked yet. Plug the node into the Blueteeth computer by USB once.";
    }
    return "Offline: can't reach the Blueteeth computer";
}

static void page_render_status(web_out_t *out, const wifi_state_t *wifi)
{
    static tunnel_node_device_info_t devices[PAGE_DEVICES];
    web_device_t                     shown[PAGE_DEVICES];
    int count = tunnel_node_device_list(devices, PAGE_DEVICES);
    for (int i = 0; i < count; i++) {
        shown[i].le   = devices[i].transport != TUNNEL_TRANSPORT_CLASSIC;
        shown[i].rssi = devices[i].rssi;
    }
    char serial4[5];
    page_serial4(serial4);
    web_status_t status = {
        .room         = node_settings_room_name(),
        .serial4      = serial4,
        .version      = {BLUETEETH_VERSION_MAJOR, BLUETEETH_VERSION_MINOR, BLUETEETH_VERSION_PATCH},
        .uptime_s     = page_now_ms() / 1000,
        .wifi_up      = wifi->link_status == CYW43_LINK_UP,
        .wifi_stored  = wifi->configured,
        .wifi_rssi    = wifi->rssi,
        .link         = page_link_text(),
        .bluetooth_on = radio_running(),
        .devices      = shown,
        .device_count = count,
    };
    web_render_status(out, &status);
}

static void page_render_setup(web_out_t *out, const char *error)
{
    const wifi_network_seen_t *seen  = NULL;
    int                        count = wifi_scan_results(&seen);
    web_network_t              networks[WIFI_SCAN_MAX];
    if (count > WIFI_SCAN_MAX) {
        count = WIFI_SCAN_MAX;
    }
    for (int i = 0; i < count; i++) {
        networks[i].ssid    = seen[i].ssid;
        networks[i].rssi    = seen[i].rssi;
        networks[i].secured = seen[i].secured;
    }
    char serial4[5];
    page_serial4(serial4);
    uint32_t left_ms = setup_until_ms - page_now_ms();
    web_setup_t setup = {
        .serial4       = serial4,
        .token         = setup_token,
        .networks      = networks,
        .network_count = count,
        .minutes_left  = (left_ms + 59999) / 60000,
        .error         = error,
    };
    // Names come from the air and may be all escapes: show fewer (the
    // weakest go first) until the page fits.
    size_t start = out->used;
    for (;;) {
        web_render_setup(out, &setup);
        if (!out->overflow || setup.network_count == 0) {
            break;
        }
        setup.network_count /= 2;
        out->used          = start;
        out->overflow      = false;
        out->data[start]   = '\0';
    }
}

static void setup_finish(btstack_timer_source_t *timer);

// The setup form. Never prints or keeps the password beyond the join.
static void page_on_join(web_out_t *out, const struct tcp_pcb *pcb, const char *body, size_t length)
{
    // From the access point's own subnet only, and only while it's open.
    const ip4_addr_t *ap_address = netif_ip4_addr(page_ap_netif());
    ip4_addr_t        remote;
    ip4_addr_set_u32(&remote, ip_addr_get_ip4_u32(&pcb->remote_ip));
    if (setup_state != SETUP_OPEN ||
        !ip4_addr_netcmp(&remote, ap_address, netif_ip4_netmask(page_ap_netif()))) {
        web_render_error(out, "403 Forbidden", "Wi-Fi setup isn't open.");
        return;
    }
    char token[WEB_TOKEN_LENGTH + 2];
    if (web_form_field(body, length, "t", token, sizeof token) < 0 ||
        !web_token_equal(setup_token, token)) {
        web_render_error(out, "403 Forbidden",
                         "This form is out of date. Open the setup page again.");
        return;
    }
    // The typed name wins over the list; a radio button left unchosen is
    // simply missing (-1).
    char chosen[WEB_MAX_SSID + 1];
    char typed[WEB_MAX_SSID + 1];
    int  chosen_length = web_form_field(body, length, "s", chosen, sizeof chosen);
    int  typed_length  = web_form_field(body, length, "o", typed, sizeof typed);
    int  password_length =
        web_form_field(body, length, "p", setup_password, sizeof setup_password);
    const char *ssid  = typed_length > 0 ? typed : chosen_length > 0 ? chosen : "";
    const char *error = NULL;
    if (typed_length == -2 || (typed_length <= 0 && chosen_length == -2)) {
        error = "That network name can't be used (at most 32 bytes).";
    } else if (password_length < 0) {
        error = "That password can't be used: at most 63 plain characters.";
    } else {
        error = web_check_network(ssid, setup_password);
    }
    memset(chosen, 0, sizeof chosen);
    if (error != NULL) {
        memset(setup_password, 0, sizeof setup_password);
        page_render_setup(out, error);
        return;
    }
    strcpy(setup_ssid, ssid);
    setup_state = SETUP_JOINING;
    report_log_private("[setup] the network is \"%s\"", setup_ssid);
    printf("[setup] network chosen; closing the setup network and joining\n");
    web_render_joining(out, setup_ssid);
    btstack_run_loop_remove_timer(&setup_timer);
    btstack_run_loop_set_timer_handler(&setup_timer, setup_finish);
    btstack_run_loop_set_timer(&setup_timer, SETUP_JOIN_DELAY_MS);
    btstack_run_loop_add_timer(&setup_timer);
}

// One complete request: writes the answer into page_out.
static void page_answer(web_out_t *out, const struct tcp_pcb *pcb, const web_request_t *request,
                        const char *body, const wifi_state_t *wifi)
{
    if (page_on_ap(pcb)) {
        // Every name resolves to the node here, so any path gets the setup
        // page: that's what a phone's sign-in check shows.
        if (request->method == WEB_METHOD_POST && strcmp(request->path, "/join") == 0) {
            page_on_join(out, pcb, body, request->content_length);
        } else if (request->method == WEB_METHOD_GET || request->method == WEB_METHOD_HEAD) {
            if (setup_state == SETUP_JOINING) {
                web_render_joining(out, setup_ssid);
            } else {
                page_render_setup(out, NULL);
            }
        } else {
            web_render_error(out, "405 Method Not Allowed", "Not here.");
        }
        return;
    }
    if (request->method != WEB_METHOD_GET && request->method != WEB_METHOD_HEAD) {
        web_render_error(out, "405 Method Not Allowed",
                         "This page is read-only. Change settings in the Blueteeth window.");
    } else if (strcmp(request->path, "/") != 0) {
        web_render_error(out, "404 Not Found", "Nothing here. The node's page is at /.");
    } else {
        page_render_status(out, wifi);
    }
}

// =============================================================================
// Callbacks (CYW43 async context)
// =============================================================================

static page_connection_t *page_connection(void *arg)
{
    return (page_connection_t *)arg;
}

// Answers a whole request (or a too-large one). page_out is sent without a
// copy (lwIP's heap also carries the tunnel), so it stays this connection's
// until everything is acknowledged; a second connection waits meanwhile.
//
// Reading the Wi-Fi state waits for the radio chip, and its driver hands lwIP
// what arrives meanwhile: the callbacks below run inside this one. So it comes
// first, before page_out is used, and the others only leave their connections
// waiting while it runs.
static err_t page_process(page_connection_t *c)
{
    static bool reading;
    c->waiting = true;
    if (reading) {
        return ERR_OK; // answered from page_on_poll
    }
    uint32_t     number = c->number;
    wifi_state_t wifi;
    reading = true;
    wifi_get_state(&wifi);
    reading = false;
    if (c->pcb == NULL || c->number != number) {
        return ERR_ABRT; // it ended meanwhile: lwIP mustn't use it again
    }
    c->waiting = false;
    web_out_t out;
    web_out_init(&out, page_out, sizeof page_out);
    web_request_t request;
    if (c->too_large) {
        web_render_error(&out, "413 Content Too Large", "That request is too large.");
    } else if (web_parse_request(c->request, c->used, &request) != WEB_PARSE_OK) {
        web_render_error(&out, "400 Bad Request", "That request wasn't understood.");
    } else {
        page_answer(&out, c->pcb, &request, c->request + request.header_length, &wifi);
    }
    // The request may hold a password: gone before anything is sent.
    memset(c->request, 0, c->used);
    c->used = 0;
    err_t err = tcp_write(c->pcb, page_out, (u16_t)out.used, 0);
    if (err != ERR_OK) {
        return page_close(c, true);
    }
    page_out_owner = c;
    c->answered_ms = page_now_ms();
    page_served++;
    tcp_output(c->pcb);
    return ERR_OK;
}

static void page_on_error(void *arg, err_t err)
{
    (void)err;
    page_connection_t *c = page_connection(arg);
    if (c != NULL) {
        c->pcb = NULL; // lwIP has freed it
        memset(c->request, 0, c->used);
        c->used = 0;
        page_release(c);
    }
}

static err_t page_on_sent(void *arg, struct tcp_pcb *pcb, u16_t length)
{
    (void)length;
    page_connection_t *c = page_connection(arg);
    if (c != NULL && c->answered_ms != 0 && tcp_sndqueuelen(pcb) == 0) {
        return page_close(c, false); // all acknowledged
    }
    return ERR_OK;
}

static err_t page_on_poll(void *arg, struct tcp_pcb *pcb)
{
    (void)pcb;
    page_connection_t *c = page_connection(arg);
    if (c == NULL) {
        return ERR_OK;
    }
    uint32_t now = page_now_ms();
    if (c->waiting && page_out_owner == NULL) {
        return page_process(c);
    }
    uint32_t limit = c->waiting ? PAGE_SEND_MS : PAGE_IDLE_MS;
    if ((c->answered_ms == 0 && now - c->opened_ms >= limit) ||
        (c->answered_ms != 0 && now - c->answered_ms >= PAGE_SEND_MS)) {
        return page_close(c, true);
    }
    return ERR_OK;
}

static err_t page_on_receive(void *arg, struct tcp_pcb *pcb, struct pbuf *p, err_t err)
{
    page_connection_t *c = page_connection(arg);
    if (c == NULL) {
        if (p != NULL) {
            pbuf_free(p);
        }
        tcp_abort(pcb);
        return ERR_ABRT;
    }
    if (p == NULL || err != ERR_OK) {
        if (p != NULL) {
            pbuf_free(p);
        }
        if (err == ERR_OK && (c->waiting || c->answered_ms != 0)) {
            // It only finished sending: the answer, sent from page_out itself,
            // still has to reach it. page_on_sent or page_on_poll closes.
            return ERR_OK;
        }
        return page_close(c, false); // the browser closed
    }
    tcp_recved(pcb, p->tot_len);
    if (c->answered_ms != 0 || c->waiting) {
        pbuf_free(p); // one request per connection; the rest is ignored
        return ERR_OK;
    }
    if (p->tot_len > sizeof c->request - c->used) {
        memset(c->request, 0, c->used);
        c->used      = 0;
        c->too_large = true;
    } else {
        c->used += pbuf_copy_partial(p, c->request + c->used, p->tot_len, 0);
        web_request_t request;
        if (web_parse_request(c->request, c->used, &request) == WEB_PARSE_MORE) {
            pbuf_free(p);
            return ERR_OK;
        }
    }
    pbuf_free(p);
    if (page_out_owner != NULL) {
        c->waiting = true; // answered from page_on_poll once the buffer is free
        return ERR_OK;
    }
    return page_process(c);
}

static err_t page_on_accept(void *arg, struct tcp_pcb *pcb, err_t err)
{
    (void)arg;
    if (err != ERR_OK || pcb == NULL) {
        return ERR_VAL;
    }
    page_connection_t *c = NULL;
    for (int i = 0; i < PAGE_CONNECTIONS && c == NULL; i++) {
        if (page_connections[i].pcb == NULL) {
            c = &page_connections[i];
        }
    }
    // A third at once, or the status page turned off while only setup listens.
    if (c == NULL || (!node_settings_status_page() && !page_on_ap(pcb))) {
        tcp_abort(pcb);
        return ERR_ABRT;
    }
    c->pcb         = pcb;
    c->number      = ++page_accepted;
    c->opened_ms   = page_now_ms();
    c->answered_ms = 0;
    c->used        = 0;
    c->waiting     = false;
    c->too_large   = false;
    tcp_arg(pcb, c);
    tcp_recv(pcb, page_on_receive);
    tcp_sent(pcb, page_on_sent);
    tcp_err(pcb, page_on_error);
    tcp_poll(pcb, page_on_poll, PAGE_POLL_TICKS);
    tcp_nagle_disable(pcb);
    return ERR_OK;
}

// =============================================================================
// Wi-Fi setup
// =============================================================================

static void setup_close(void)
{
    for (int i = 0; i < PAGE_CONNECTIONS; i++) {
        page_connection_t *c = &page_connections[i];
        if (c->pcb != NULL && page_on_ap(c->pcb)) {
            page_close(c, true);
        }
    }
    setup_net_stop();
    wifi_ap_stop();
    setup_state = SETUP_OFF;
    memset(setup_token, 0, sizeof setup_token);
    btstack_run_loop_remove_timer(&setup_timer);
    page_listen_update();
}

static void setup_finish(btstack_timer_source_t *timer)
{
    (void)timer;
    setup_close();
    wifi_pause(false);
    bool stored = wifi_set(setup_ssid, setup_password);
    memset(setup_password, 0, sizeof setup_password);
    printf("[setup] %s\n", stored ? "network stored; joining it"
                                   : "couldn't store the network; nothing changed");
}

static void setup_on_check(btstack_timer_source_t *timer)
{
    if (setup_state != SETUP_OPEN) {
        return;
    }
    if ((int32_t)(page_now_ms() - setup_until_ms) >= 0) {
        printf("[setup] 10 minutes are up; closing the setup network\n");
        setup_close();
        wifi_pause(false);
        return;
    }
    btstack_run_loop_set_timer(timer, SETUP_CHECK_MS);
    btstack_run_loop_add_timer(timer);
}

static void setup_open(void)
{
    char ssid[NODE_PAGE_SETUP_NAME];
    char password[SETUP_PASSWORD_LENGTH + 1];
    node_page_setup_name(ssid);
    if (!setup_password_get(password) || !wifi_ap_start(ssid, password) ||
        !setup_net_start(page_ap_netif())) {
        memset(password, 0, sizeof password);
        printf("[setup] can't start the setup network\n");
        wifi_ap_stop();
        setup_state = SETUP_OFF;
        wifi_pause(false);
        return;
    }
    rng_128_t random;
    get_rand_128(&random);
    web_token_from_bytes((const uint8_t *)&random, setup_token);
    memset(&random, 0, sizeof random);
    setup_state    = SETUP_OPEN;
    setup_until_ms = page_now_ms() + SETUP_MINUTES * 60u * 1000u;
    page_listen_update();
    btstack_run_loop_remove_timer(&setup_timer);
    btstack_run_loop_set_timer_handler(&setup_timer, setup_on_check);
    btstack_run_loop_set_timer(&setup_timer, SETUP_CHECK_MS);
    btstack_run_loop_add_timer(&setup_timer);
    printf("[setup] network \"%s\" is on for %d minutes: join it with a phone and open "
           "http://192.168.4.1/ (its password is on the node's page in the Blueteeth window)\n",
           ssid, SETUP_MINUTES);
    report_log_private("[setup] its password: %s", password);
    memset(password, 0, sizeof password);
}

// =============================================================================
// Public API
// =============================================================================

void node_page_setup_name(char out[NODE_PAGE_SETUP_NAME])
{
    char serial4[5];
    page_serial4(serial4);
    snprintf(out, NODE_PAGE_SETUP_NAME, "Blueteeth-setup-%s", serial4);
}

void node_page_init(void)
{
    page_listen_update();
}

void node_page_setting_changed(void)
{
    page_listen_update();
}

bool node_page_setup_start(bool forced)
{
    if (setup_state != SETUP_OFF) {
        printf("[setup] already on\n");
        return false;
    }
    const char *refused = forced ? NULL : wifi_setup_refused();
    if (refused != NULL) {
        printf("[setup] not started: %s\n", refused);
        return false;
    }
    printf("[setup] Wi-Fi setup: looking for networks first\n");
    setup_state = SETUP_SCANNING;
    wifi_pause(true);
    if (!wifi_scan_start()) {
        setup_open(); // without a list: the name can still be typed
    }
    return true;
}

void node_page_scan_done(bool ok)
{
    (void)ok;
    if (setup_state == SETUP_SCANNING) {
        setup_open();
    }
}

void node_page_setup_stop(void)
{
    if (setup_state == SETUP_OFF) {
        return;
    }
    bool was_scanning = setup_state == SETUP_SCANNING;
    memset(setup_password, 0, sizeof setup_password);
    if (was_scanning) {
        setup_state = SETUP_OFF; // the scan's end finds nothing to open
    } else {
        setup_close();
    }
    wifi_pause(false);
    printf("[setup] closed\n");
}

bool node_page_setup_active(void)
{
    return setup_state != SETUP_OFF;
}

void node_page_print_status(void)
{
    static const char *const states[] = {"off", "looking for networks", "open", "joining"};
    int                      open     = 0;
    for (int i = 0; i < PAGE_CONNECTIONS; i++) {
        open += page_connections[i].pcb != NULL;
    }
    printf("[page] status page %s (setting 0x0C), port %d %s, %d connection(s) open, %lu "
           "answered\n",
           node_settings_status_page() ? "on" : "off", PAGE_PORT,
           page_listener != NULL ? "listening" : "closed", open, (unsigned long)page_served);
    printf("[page] Wi-Fi setup %s", states[setup_state]);
    if (setup_state == SETUP_OPEN) {
        printf(", %lu s left, %s", (unsigned long)((setup_until_ms - page_now_ms()) / 1000),
               setup_net_leased() ? "a phone has joined" : "no phone yet");
    }
    printf("\n");
    char ssid[NODE_PAGE_SETUP_NAME];
    char password[SETUP_PASSWORD_LENGTH + 1];
    node_page_setup_name(ssid);
    if (setup_password_get(password)) {
        report_log_private("[page] the setup network: \"%s\", password %s", ssid, password);
    }
    memset(password, 0, sizeof password);
}
