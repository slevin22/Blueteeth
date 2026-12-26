/*
 * Tests for node_page.c's connections: an answer reaches the browser it is
 * for, whatever else lwIP hands over while it is made. lwIP, BTstack and the
 * Pico SDK are stand-ins (stubs/).
 */

#include "node_page.h"

#include <stdint.h>
#include <string.h>

#include "btstack.h"
#include "lwip/tcp.h"
#include "net_link.h"
#include "node_settings.h"
#include "pico/rand.h"
#include "pico/time.h"
#include "pico/unique_id.h"
#include "radio.h"
#include "report_log.h"
#include "setup_net.h"
#include "storage.h"
#include "test_harness.h"
#include "tunnel_node.h"
#include "usb_link.h"
#include "wifi.h"

// =============================================================================
// Stand-ins: the node
// =============================================================================

static uint32_t test_now_ms;
static void (*test_while_reading_wifi)(void); // what lwIP hands over during the read

uint32_t btstack_run_loop_get_time_ms(void)
{
    return test_now_ms;
}
void btstack_run_loop_set_timer(btstack_timer_source_t *timer, uint32_t ms)
{
    (void)timer, (void)ms;
}
void btstack_run_loop_set_timer_handler(btstack_timer_source_t *timer,
                                        void (*process)(btstack_timer_source_t *timer))
{
    timer->process = process;
}
void btstack_run_loop_add_timer(btstack_timer_source_t *timer)
{
    (void)timer;
}
int btstack_run_loop_remove_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    return 0;
}
absolute_time_t get_absolute_time(void)
{
    return test_now_ms;
}
uint32_t to_ms_since_boot(absolute_time_t time)
{
    return (uint32_t)time;
}
void get_rand_128(rng_128_t *out)
{
    memset(out, 0x5A, sizeof *out);
}
void pico_get_unique_board_id_string(char *out, unsigned length)
{
    snprintf(out, length, "2307530000006681");
}

// The node's flash: one record, the setup network's password.
static char test_stored[32];
static int  test_stored_size;
static bool test_flash_refuses;

int storage_get(uint32_t tag, void *out, uint32_t size)
{
    (void)tag;
    if (test_stored_size == 0 || (uint32_t)test_stored_size > size) {
        return 0;
    }
    memcpy(out, test_stored, (size_t)test_stored_size);
    return test_stored_size;
}
bool storage_set(uint32_t tag, const void *data, uint32_t size)
{
    (void)tag;
    if (test_flash_refuses || size > sizeof test_stored) {
        return false;
    }
    memcpy(test_stored, data, size);
    test_stored_size = (int)size;
    return true;
}
void report_log_private(const char *format, ...)
{
    (void)format;
}

static char test_ap_password[64]; // what the setup network was opened with
static int  test_ap_starts;

static bool test_status_page = true; // the setting, off by default on a node

bool node_settings_status_page(void)
{
    return test_status_page;
}
const char *node_settings_room_name(void)
{
    return "Study";
}
bool usb_link_service_present(void)
{
    return false;
}
bool net_link_ready(void)
{
    return true;
}
bool net_link_configured(void)
{
    return true;
}
bool radio_running(void)
{
    return true;
}
int tunnel_node_device_list(tunnel_node_device_info_t *out, int max)
{
    (void)out, (void)max;
    return 0;
}
bool setup_net_start(struct netif *ap)
{
    (void)ap;
    return true;
}
void setup_net_stop(void)
{
}
bool setup_net_leased(void)
{
    return false;
}

void wifi_get_state(wifi_state_t *state)
{
    void (*meanwhile)(void) = test_while_reading_wifi;
    test_while_reading_wifi = NULL;
    memset(state, 0, sizeof *state);
    if (meanwhile != NULL) {
        meanwhile();
    }
}
static struct netif test_ap;
struct netif       *wifi_ap_netif(void)
{
    return &test_ap;
}
int wifi_scan_results(const wifi_network_seen_t **networks)
{
    *networks = NULL;
    return 0;
}
bool wifi_scan_start(void)
{
    return false;
}
void wifi_pause(bool paused)
{
    (void)paused;
}
bool wifi_set(const char *ssid, const char *password)
{
    (void)ssid, (void)password;
    return true;
}
bool wifi_ap_start(const char *ssid, const char *password)
{
    (void)ssid;
    snprintf(test_ap_password, sizeof test_ap_password, "%s", password);
    test_ap_starts++;
    return true;
}
void wifi_ap_stop(void)
{
}
const char *wifi_setup_refused(void)
{
    return NULL;
}

// =============================================================================
// Stand-ins: lwIP
// =============================================================================

static struct tcp_pcb test_listener;
static struct tcp_pcb test_browsers[3];

u16_t pbuf_copy_partial(const struct pbuf *p, void *out, u16_t length, u16_t offset)
{
    memcpy(out, p->payload + offset, length);
    return length;
}
u8_t pbuf_free(struct pbuf *p)
{
    (void)p;
    return 1;
}
struct tcp_pcb *tcp_new_ip_type(u8_t type)
{
    (void)type;
    return &test_listener;
}
err_t tcp_bind(struct tcp_pcb *pcb, const ip_addr_t *a, u16_t port)
{
    (void)pcb, (void)a, (void)port;
    return ERR_OK;
}
struct tcp_pcb *tcp_listen_with_backlog(struct tcp_pcb *pcb, u8_t backlog)
{
    (void)backlog;
    return pcb;
}
void tcp_accept(struct tcp_pcb *pcb, tcp_accept_fn accept)
{
    pcb->accept = accept;
}
void tcp_arg(struct tcp_pcb *pcb, void *arg)
{
    pcb->arg = arg;
}
void tcp_recv(struct tcp_pcb *pcb, tcp_recv_fn recv)
{
    pcb->recv = recv;
}
void tcp_sent(struct tcp_pcb *pcb, tcp_sent_fn sent)
{
    pcb->sent = sent;
}
void tcp_err(struct tcp_pcb *pcb, tcp_err_fn error)
{
    pcb->error = error;
}
void tcp_poll(struct tcp_pcb *pcb, tcp_poll_fn poll, u8_t interval)
{
    (void)interval;
    pcb->poll = poll;
}
err_t tcp_output(struct tcp_pcb *pcb)
{
    (void)pcb;
    return ERR_OK;
}
void tcp_recved(struct tcp_pcb *pcb, u16_t length)
{
    (void)pcb, (void)length;
}

err_t tcp_write(struct tcp_pcb *pcb, const void *data, u16_t length, u8_t flags)
{
    CHECK(pcb != NULL);
    CHECK(flags == 0);
    if (pcb == NULL) {
        return ERR_VAL;
    }
    pcb->data   = data;
    pcb->length = length;
    return ERR_OK;
}

err_t tcp_close(struct tcp_pcb *pcb)
{
    pcb->closed = true;
    return ERR_OK;
}

void tcp_abort(struct tcp_pcb *pcb)
{
    pcb->aborted = true;
}

// =============================================================================
// Browsers
// =============================================================================

static const char GET[] = "GET / HTTP/1.1\r\nHost: node\r\n\r\n";

static struct tcp_pcb *connect_browser(int i)
{
    struct tcp_pcb *pcb = &test_browsers[i];
    memset(pcb, 0, sizeof *pcb);
    CHECK(test_listener.accept(NULL, pcb, ERR_OK) == ERR_OK);
    return pcb;
}

static err_t ask(struct tcp_pcb *pcb)
{
    struct pbuf p = {.tot_len = sizeof GET - 1, .payload = GET};
    return pcb->recv(pcb->arg, pcb, &p, ERR_OK);
}

// The browser has everything it was sent, and it was a whole page.
static void check_page_arrives(struct tcp_pcb *pcb)
{
    CHECK(pcb->data != NULL);
    if (pcb->data == NULL) {
        return;
    }
    CHECK(strncmp(pcb->data, "HTTP/1.1 200 OK\r\n", 17) == 0);
    CHECK(memcmp(pcb->data + pcb->length - 7, "</html>", 7) == 0);
    CHECK(strlen(pcb->data) == pcb->length);
    u16_t length = pcb->length;
    pcb->data    = NULL;
    pcb->sent(pcb->arg, pcb, length);
    CHECK(pcb->closed && !pcb->aborted);
}

static void setup(void)
{
    test_now_ms += 60000;
    node_page_init();
}

// =============================================================================
// Tests
// =============================================================================

static void a_browser_gets_the_status_page(void)
{
    setup();
    struct tcp_pcb *browser = connect_browser(0);
    CHECK(ask(browser) == ERR_OK);
    check_page_arrives(browser);
}

static void second_browser_asks(void)
{
    CHECK(ask(&test_browsers[1]) == ERR_OK);
}

static void a_second_browser_waits_for_the_first_answer(void)
{
    setup();
    struct tcp_pcb *first   = connect_browser(0);
    struct tcp_pcb *second  = connect_browser(1);
    test_while_reading_wifi = second_browser_asks;
    CHECK(ask(first) == ERR_OK);
    CHECK(second->data == NULL); // page_out is the first one's
    check_page_arrives(first);
    CHECK(second->poll(second->arg, second) == ERR_OK);
    check_page_arrives(second);
}

static void first_browser_resets(void)
{
    tcp_err_fn error = test_browsers[0].error;
    void      *arg   = test_browsers[0].arg;
    error(arg, ERR_ABRT); // lwIP has freed it
}

static void a_browser_that_resets_while_answered_is_left_alone(void)
{
    setup();
    struct tcp_pcb *first   = connect_browser(0);
    test_while_reading_wifi = first_browser_resets;
    CHECK(ask(first) == ERR_ABRT); // so lwIP doesn't use the freed connection
    CHECK(first->data == NULL);
    struct tcp_pcb *next = connect_browser(1);
    CHECK(ask(next) == ERR_OK);
    check_page_arrives(next);
}

static void first_browser_is_replaced(void)
{
    first_browser_resets();
    connect_browser(2); // takes the same entry
}

static void a_new_connection_in_the_same_entry_isnt_answered_for_the_old(void)
{
    setup();
    struct tcp_pcb *first   = connect_browser(0);
    test_while_reading_wifi = first_browser_is_replaced;
    CHECK(ask(first) == ERR_ABRT);
    CHECK(test_browsers[2].data == NULL);
    CHECK(ask(&test_browsers[2]) == ERR_OK);
    check_page_arrives(&test_browsers[2]);
}

static void a_browser_that_finished_sending_still_gets_its_page(void)
{
    setup();
    struct tcp_pcb *browser = connect_browser(0);
    CHECK(ask(browser) == ERR_OK);
    CHECK(browser->recv(browser->arg, browser, NULL, ERR_OK) == ERR_OK);
    check_page_arrives(browser);
}

static void a_waiting_browser_that_finished_sending_still_gets_its_page(void)
{
    setup();
    struct tcp_pcb *first  = connect_browser(0);
    struct tcp_pcb *second = connect_browser(1);
    CHECK(ask(first) == ERR_OK);
    CHECK(ask(second) == ERR_OK);
    CHECK(second->recv(second->arg, second, NULL, ERR_OK) == ERR_OK);
    check_page_arrives(first);
    CHECK(second->poll(second->arg, second) == ERR_OK);
    check_page_arrives(second);
}

static void a_browser_that_leaves_without_asking_is_closed(void)
{
    setup();
    struct tcp_pcb *browser = connect_browser(0);
    CHECK(browser->recv(browser->arg, browser, NULL, ERR_OK) == ERR_OK);
    CHECK(browser->closed);
}

static void an_answer_never_acknowledged_is_given_up(void)
{
    setup();
    struct tcp_pcb *browser = connect_browser(0);
    CHECK(ask(browser) == ERR_OK);
    CHECK(browser->recv(browser->arg, browser, NULL, ERR_OK) == ERR_OK);
    test_now_ms += 10000;
    CHECK(browser->poll(browser->arg, browser) == ERR_ABRT);
    CHECK(browser->aborted);
}

// The status page is off by default: Wi-Fi setup, which a new node needs, must
// serve its page all the same, and only through the setup network.
static void setup_serves_with_the_status_page_off(void)
{
    test_status_page = false;
    node_page_setting_changed();
    CHECK(test_listener.closed);
    memset(&test_listener, 0, sizeof test_listener);
    setup();
    CHECK(test_listener.accept == NULL); // nothing listens

    test_ap.up           = true;
    test_ap.address.addr = 0x0104A8C0u;
    test_ap.netmask.addr = 0x00FFFFFFu;
    CHECK(node_page_setup_start(false));
    CHECK(test_listener.accept != NULL);

    struct tcp_pcb *outside = &test_browsers[0]; // not on the setup network
    memset(outside, 0, sizeof *outside);
    CHECK(test_listener.accept(NULL, outside, ERR_OK) == ERR_ABRT);

    struct tcp_pcb *phone = &test_browsers[1];
    memset(phone, 0, sizeof *phone);
    phone->local_ip = test_ap.address;
    CHECK(test_listener.accept(NULL, phone, ERR_OK) == ERR_OK);
    CHECK(ask(phone) == ERR_OK);
    check_page_arrives(phone);

    node_page_setup_stop();
    CHECK(test_listener.closed);
    test_ap.up       = false;
    test_status_page = true;
}

// The home network's password is typed on the setup page, so the setup network
// must never be open: always the node's own password, the same every time.
static void the_setup_network_has_the_nodes_password(void)
{
    test_ap.up           = true;
    test_ap.address.addr = 0x0104A8C0u;
    test_ap.netmask.addr = 0x00FFFFFFu;
    test_stored_size     = 0;
    test_ap_starts       = 0;
    CHECK(node_page_setup_start(false));
    CHECK(test_ap_starts == 1);
    CHECK(strlen(test_ap_password) == 14 && test_ap_password[4] == '-');
    node_page_setup_stop();

    char first[64];
    strcpy(first, test_ap_password);
    CHECK(node_page_setup_start(false));
    CHECK_STR(test_ap_password, first);
    node_page_setup_stop();

    // A record that makes no sense is replaced, not used.
    memset(test_stored, 0, sizeof test_stored);
    CHECK(node_page_setup_start(false));
    CHECK(strlen(test_ap_password) == 14);
    node_page_setup_stop();

    // One that can't be stored could never be shown to anybody.
    test_stored_size   = 0;
    test_flash_refuses = true;
    test_ap_starts     = 0;
    node_page_setup_start(false);
    CHECK(test_ap_starts == 0);
    CHECK(!node_page_setup_active());
    test_flash_refuses = false;
    test_ap.up         = false;
}

int main(void)
{
    RUN_TEST(a_browser_gets_the_status_page);
    RUN_TEST(a_second_browser_waits_for_the_first_answer);
    RUN_TEST(a_browser_that_resets_while_answered_is_left_alone);
    RUN_TEST(a_new_connection_in_the_same_entry_isnt_answered_for_the_old);
    RUN_TEST(a_browser_that_finished_sending_still_gets_its_page);
    RUN_TEST(a_waiting_browser_that_finished_sending_still_gets_its_page);
    RUN_TEST(a_browser_that_leaves_without_asking_is_closed);
    RUN_TEST(an_answer_never_acknowledged_is_given_up);
    RUN_TEST(setup_serves_with_the_status_page_off);
    RUN_TEST(the_setup_network_has_the_nodes_password);
    return test_harness_summary();
}
