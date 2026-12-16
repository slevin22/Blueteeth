/*
 * Roam BT ESP32 test firmware (docs/esp32.md).
 *
 * Answers the questions that decide whether an original ESP32 can be a
 * Wi-Fi-only node, before any porting:
 *
 *   1. Classic HID: do PlayStation and Switch controllers pair, connect and
 *      reconnect by themselves (BTstack, the version the nodes run)?
 *   2. Shared address: can the node take another node's Bluetooth address,
 *      so a controller paired with one reconnects to the other? The ESP32's
 *      controller has no "set address" command; the Bluetooth MAC is set
 *      before the controller starts, kept in NVS.
 *   3. Coexistence: with Wi-Fi joined and busy, do reports still arrive
 *      steadily, and how slow is Wi-Fi (ping from the PC) with Bluetooth on?
 *
 * Driven from the serial console (115200 baud), one command per line;
 * `help` lists them. The Wi-Fi password is stored in NVS and never printed.
 */

// =============================================================================
// Includes
// =============================================================================

#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "esp_event.h"
#include "esp_mac.h"
#include "esp_netif.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "lwip/sockets.h"
#include "nvs.h"
#include "nvs_flash.h"

#include "btstack.h"
#include "btstack_port_esp32.h"
#include "btstack_run_loop.h"
#include "btstack_stdin.h"
#include "btstack_stdio_esp32.h"

#include "sdkconfig.h"
#if !CONFIG_IDF_TARGET_ESP32
#error "Only the original ESP32 has Classic Bluetooth (PlayStation and Switch controllers need it)"
#endif

// =============================================================================
// Constants
// =============================================================================

#define TEST_NVS_NAMESPACE "roambt-test"
#define TEST_NVS_ADDRESS   "bt_addr"
#define TEST_NVS_SSID      "ssid"
#define TEST_NVS_PASSWORD  "password"

enum {
    TEST_LINE_MAX        = 160,
    TEST_STATS_MS        = 5000, // how often connected controllers' report timing is printed
    TEST_INQUIRY_UNITS   = 8,    // × 1.28 s
    TEST_LOAD_SIZE       = 64,   // bytes per load packet: about a tunnel frame
    TEST_LOAD_MAX_RATE   = 1000, // packets a second
    TEST_MAX_LINKS       = 4,
    TEST_DESCRIPTOR_SIZE = 1024,
};

// Report gaps are counted in these buckets (ms): ≤ 10, ≤ 20, ≤ 50, more.
static const uint32_t TEST_GAP_LIMITS_MS[] = {10, 20, 50};
#define TEST_GAP_BUCKETS (sizeof TEST_GAP_LIMITS_MS / sizeof TEST_GAP_LIMITS_MS[0] + 1)

// =============================================================================
// Types
// =============================================================================

// One connected controller and its report timing since the last print.
typedef struct {
    bool      used;
    uint16_t  cid;
    bd_addr_t address;
    int64_t   last_us;  // the last report's arrival
    uint32_t  reports;  // since the last print
    uint32_t  gaps[TEST_GAP_BUCKETS];
    uint32_t  longest_ms;
    uint32_t  total;    // since it connected
} test_link_t;

// =============================================================================
// State
// =============================================================================

static btstack_packet_callback_registration_t test_hci_registration;
static btstack_timer_source_t                 test_stats_timer;
static uint8_t                                test_descriptors[TEST_DESCRIPTOR_SIZE];
static test_link_t                            test_links[TEST_MAX_LINKS];
static char                                   test_line[TEST_LINE_MAX];
static size_t                                 test_line_length;

// Wi-Fi, written by the event task and read by the console (single words).
static volatile bool     test_wifi_up;
static volatile uint32_t test_wifi_ip; // network order
static volatile uint32_t test_wifi_drops;
static bool              test_wifi_started;

// The load generator's settings (read by its task).
static volatile uint32_t test_load_rate; // packets a second; 0: off
static volatile uint32_t test_load_ip;   // network order
static volatile uint16_t test_load_port;
static volatile uint32_t test_load_sent;
static volatile uint32_t test_load_failed;

// =============================================================================
// Helpers
// =============================================================================

static bool test_parse_address(const char *text, bd_addr_t out)
{
    return text != NULL && sscanf_bd_addr(text, out) != 0;
}

static test_link_t *test_link_by_cid(uint16_t cid)
{
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        if (test_links[i].used && test_links[i].cid == cid) {
            return &test_links[i];
        }
    }
    return NULL;
}

static test_link_t *test_link_new(uint16_t cid)
{
    test_link_t *link = test_link_by_cid(cid);
    if (link != NULL) {
        return link;
    }
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        if (!test_links[i].used) {
            memset(&test_links[i], 0, sizeof test_links[i]);
            test_links[i].used = true;
            test_links[i].cid  = cid;
            return &test_links[i];
        }
    }
    return NULL;
}

static bool test_nvs_get_string(const char *key, char *out, size_t size)
{
    nvs_handle_t nvs;
    if (nvs_open(TEST_NVS_NAMESPACE, NVS_READONLY, &nvs) != ESP_OK) {
        return false;
    }
    size_t    length = size;
    esp_err_t err    = nvs_get_str(nvs, key, out, &length);
    nvs_close(nvs);
    return err == ESP_OK;
}

static bool test_nvs_set(const char *key, const void *data, size_t size, bool text)
{
    nvs_handle_t nvs;
    if (nvs_open(TEST_NVS_NAMESPACE, NVS_READWRITE, &nvs) != ESP_OK) {
        return false;
    }
    esp_err_t err;
    if (data == NULL) {
        err = nvs_erase_key(nvs, key);
        if (err == ESP_ERR_NVS_NOT_FOUND) {
            err = ESP_OK;
        }
    } else if (text) {
        err = nvs_set_str(nvs, key, (const char *)data);
    } else {
        err = nvs_set_blob(nvs, key, data, size);
    }
    if (err == ESP_OK) {
        err = nvs_commit(nvs);
    }
    nvs_close(nvs);
    return err == ESP_OK;
}

// =============================================================================
// Shared address (question 2)
// =============================================================================

// Before the Bluetooth controller starts: take the stored address, if any.
static void test_apply_address(void)
{
    nvs_handle_t nvs;
    if (nvs_open(TEST_NVS_NAMESPACE, NVS_READONLY, &nvs) != ESP_OK) {
        return;
    }
    uint8_t   address[6];
    size_t    length = sizeof address;
    esp_err_t err    = nvs_get_blob(nvs, TEST_NVS_ADDRESS, address, &length);
    nvs_close(nvs);
    if (err != ESP_OK || length != sizeof address) {
        return;
    }
    err = esp_iface_mac_addr_set(address, ESP_MAC_BT);
    printf("[addr] stored address %02X:%02X:%02X:%02X:%02X:%02X: %s\n", address[0], address[1],
           address[2], address[3], address[4], address[5],
           err == ESP_OK ? "set for Bluetooth" : esp_err_to_name(err));
}

// =============================================================================
// Wi-Fi (question 3)
// =============================================================================

static void test_on_wifi_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    (void)arg;
    if (base == WIFI_EVENT && id == WIFI_EVENT_STA_START) {
        esp_wifi_connect();
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
        const wifi_event_sta_disconnected_t *event = data;
        if (test_wifi_up) {
            test_wifi_drops++;
        }
        test_wifi_up = false;
        printf("[wifi] disconnected (reason %u); joining again\n", event->reason);
        esp_wifi_connect();
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        const ip_event_got_ip_t *event = data;
        test_wifi_ip                   = event->ip_info.ip.addr;
        test_wifi_up                   = true;
        printf("[wifi] connected as " IPSTR "\n", IP2STR(&event->ip_info.ip));
    }
}

// Joins the stored network, if there is one. Called once at start and after
// `wifi <ssid> <password>`.
static void test_wifi_join(void)
{
    char ssid[33];
    char password[65];
    if (!test_nvs_get_string(TEST_NVS_SSID, ssid, sizeof ssid)) {
        printf("[wifi] no network stored: wifi <ssid> <password>\n");
        return;
    }
    if (!test_nvs_get_string(TEST_NVS_PASSWORD, password, sizeof password)) {
        password[0] = '\0';
    }
    if (!test_wifi_started) {
        ESP_ERROR_CHECK(esp_netif_init());
        ESP_ERROR_CHECK(esp_event_loop_create_default());
        esp_netif_create_default_wifi_sta();
        wifi_init_config_t config = WIFI_INIT_CONFIG_DEFAULT();
        ESP_ERROR_CHECK(esp_wifi_init(&config));
        ESP_ERROR_CHECK(esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID,
                                                   test_on_wifi_event, NULL));
        ESP_ERROR_CHECK(esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP,
                                                   test_on_wifi_event, NULL));
        ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    } else {
        esp_wifi_stop();
    }
    wifi_config_t config = {0};
    strncpy((char *)config.sta.ssid, ssid, sizeof config.sta.ssid);
    strncpy((char *)config.sta.password, password, sizeof config.sta.password);
    memset(password, 0, sizeof password);
    config.sta.threshold.authmode = WIFI_AUTH_WPA2_PSK;
    config.sta.pmf_cfg.capable    = true;
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &config));
    memset(&config, 0, sizeof config);
    ESP_ERROR_CHECK(esp_wifi_start());
    test_wifi_started = true;
    printf("[wifi] joining \"%s\"\n", ssid);
}

static void test_wifi_status(void)
{
    if (!test_wifi_started) {
        printf("[wifi] off (no network stored)\n");
        return;
    }
    wifi_ps_type_t ps = WIFI_PS_NONE;
    esp_wifi_get_ps(&ps);
    const char *ps_name = ps == WIFI_PS_NONE      ? "none"
                          : ps == WIFI_PS_MIN_MODEM ? "min modem"
                                                    : "max modem";
    if (!test_wifi_up) {
        printf("[wifi] not connected; power save %s; drops %" PRIu32 "\n", ps_name, test_wifi_drops);
        return;
    }
    wifi_ap_record_t ap;
    int              rssi = esp_wifi_sta_get_ap_info(&ap) == ESP_OK ? ap.rssi : 0;
    uint32_t         ip   = test_wifi_ip;
    printf("[wifi] connected as %u.%u.%u.%u, %d dBm, channel %u; power save %s; drops %" PRIu32
           "\n",
           (unsigned)(ip & 0xff), (unsigned)((ip >> 8) & 0xff), (unsigned)((ip >> 16) & 0xff),
           (unsigned)(ip >> 24), rssi, ap.primary, ps_name, test_wifi_drops);
}

// The load generator: UDP packets to the PC, like a busy tunnel. The PC can
// drop them; the radio sends them all the same.
static void test_load_task(void *arg)
{
    (void)arg;
    int      sock    = -1;
    uint8_t  payload[TEST_LOAD_SIZE];
    uint32_t credit  = 0; // packets owed, × 1000
    memset(payload, 0x5a, sizeof payload);
    for (;;) {
        vTaskDelay(1);
        uint32_t rate = test_load_rate;
        if (rate == 0 || !test_wifi_up) {
            credit = 0;
            continue;
        }
        if (sock < 0) {
            sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
            if (sock < 0) {
                continue;
            }
        }
        struct sockaddr_in to = {
            .sin_family      = AF_INET,
            .sin_port        = htons(test_load_port),
            .sin_addr.s_addr = test_load_ip,
        };
        credit += rate; // per 1 ms tick
        while (credit >= 1000) {
            credit -= 1000;
            if (sendto(sock, payload, sizeof payload, 0, (struct sockaddr *)&to, sizeof to) < 0) {
                test_load_failed++;
            } else {
                test_load_sent++;
            }
        }
    }
}

// =============================================================================
// Report timing (questions 1 and 3)
// =============================================================================

static void test_note_report(test_link_t *link)
{
    int64_t now = esp_timer_get_time();
    if (link->last_us != 0) {
        uint32_t gap_ms = (uint32_t)((now - link->last_us) / 1000);
        size_t   bucket = 0;
        while (bucket < TEST_GAP_BUCKETS - 1 && gap_ms > TEST_GAP_LIMITS_MS[bucket]) {
            bucket++;
        }
        link->gaps[bucket]++;
        if (gap_ms > link->longest_ms) {
            link->longest_ms = gap_ms;
        }
    }
    link->last_us = now;
    link->reports++;
    link->total++;
}

static void test_print_stats(bool always)
{
    bool any = false;
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        test_link_t *link = &test_links[i];
        if (!link->used) {
            continue;
        }
        any = true;
        printf("[stats] %s: %" PRIu32 " reports in %d s (%.1f/s); gaps <=10 ms %" PRIu32
               ", <=20 %" PRIu32 ", <=50 %" PRIu32 ", >50 %" PRIu32 "; longest %" PRIu32 " ms\n",
               bd_addr_to_str(link->address), link->reports, TEST_STATS_MS / 1000,
               link->reports * 1000.0 / TEST_STATS_MS, link->gaps[0], link->gaps[1],
               link->gaps[2], link->gaps[3], link->longest_ms);
        link->reports    = 0;
        link->longest_ms = 0;
        memset(link->gaps, 0, sizeof link->gaps);
    }
    if (any || always) {
        printf("[stats] Wi-Fi %s; load %" PRIu32 "/s, %" PRIu32 " sent, %" PRIu32
               " failed since the last print\n",
               test_wifi_up ? "up" : "down", test_load_rate, test_load_sent, test_load_failed);
        test_load_sent   = 0;
        test_load_failed = 0;
    }
}

static void test_on_stats_timer(btstack_timer_source_t *timer)
{
    test_print_stats(false);
    btstack_run_loop_set_timer(timer, TEST_STATS_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Bluetooth (questions 1 and 2)
// =============================================================================

static void test_on_hid_event(const uint8_t *packet)
{
    switch (hci_event_hid_meta_get_subevent_code(packet)) {
    case HID_SUBEVENT_INCOMING_CONNECTION: {
        uint16_t cid = hid_subevent_incoming_connection_get_hid_cid(packet);
        printf("[hid] incoming connection; accepting\n");
        hid_host_accept_connection(cid, HID_PROTOCOL_MODE_REPORT);
        break;
    }
    case HID_SUBEVENT_CONNECTION_OPENED: {
        bd_addr_t address;
        hid_subevent_connection_opened_get_bd_addr(packet, address);
        uint8_t status = hid_subevent_connection_opened_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[hid] %s: connection failed, status 0x%02x\n", bd_addr_to_str(address), status);
            break;
        }
        uint16_t     cid  = hid_subevent_connection_opened_get_hid_cid(packet);
        test_link_t *link = test_link_new(cid);
        if (link != NULL) {
            bd_addr_copy(link->address, address);
        }
        printf("[hid] %s connected (cid %u)\n", bd_addr_to_str(address), cid);
        break;
    }
    case HID_SUBEVENT_CONNECTION_CLOSED: {
        test_link_t *link = test_link_by_cid(hid_subevent_connection_closed_get_hid_cid(packet));
        if (link != NULL) {
            printf("[hid] %s disconnected after %" PRIu32 " reports\n",
                   bd_addr_to_str(link->address), link->total);
            link->used = false;
        }
        break;
    }
    case HID_SUBEVENT_REPORT: {
        test_link_t *link = test_link_by_cid(hid_subevent_report_get_hid_cid(packet));
        if (link != NULL) {
            test_note_report(link);
        }
        break;
    }
    default:
        break;
    }
}

static void test_on_packet(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case BTSTACK_EVENT_STATE:
        if (btstack_event_state_get_state(packet) == HCI_STATE_WORKING) {
            bd_addr_t local;
            gap_local_bd_addr(local);
            printf("[bt] up as %s; type help\n", bd_addr_to_str(local));
        }
        break;
    case HCI_EVENT_PIN_CODE_REQUEST: {
        // Legacy pairing (some Switch controllers): the PIN the Pico node answers.
        bd_addr_t address;
        hci_event_pin_code_request_get_bd_addr(packet, address);
        printf("[bt] %s asked for a legacy PIN; answering 0000\n", bd_addr_to_str(address));
        gap_pin_code_response(address, "0000");
        break;
    }
    case GAP_EVENT_INQUIRY_RESULT: {
        bd_addr_t address;
        gap_event_inquiry_result_get_bd_addr(packet, address);
        uint32_t cod   = gap_event_inquiry_result_get_class_of_device(packet);
        bool     input = ((cod >> 8) & 0x1f) == 0x05; // major class: peripheral
        char     name[64] = "";
        if (gap_event_inquiry_result_get_name_available(packet)) {
            int length = gap_event_inquiry_result_get_name_len(packet);
            if (length > (int)sizeof name - 1) {
                length = sizeof name - 1;
            }
            memcpy(name, gap_event_inquiry_result_get_name(packet), (size_t)length);
            name[length] = '\0';
        }
        printf("[scan] %s class 0x%06" PRIx32 "%s %s\n", bd_addr_to_str(address), cod,
               input ? " (input device)" : "", name);
        break;
    }
    case GAP_EVENT_INQUIRY_COMPLETE:
        printf("[scan] done\n");
        break;
    case HCI_EVENT_HID_META:
        test_on_hid_event(packet);
        break;
    default:
        break;
    }
}

// =============================================================================
// Console
// =============================================================================

static void test_help(void)
{
    printf("Commands:\n"
           "  scan                         look for Classic devices (put a controller in pairing mode)\n"
           "  connect <address>            pair with / connect to a controller\n"
           "  stats                        report timing now (also every 5 s while connected)\n"
           "  forget                       delete all link keys\n"
           "  addr                         this ESP32's Bluetooth address\n"
           "  addr set <address>           take this address (another node's), then restart\n"
           "  addr clear                   back to the ESP32's own address, then restart\n"
           "  wifi                         Wi-Fi status and power saving\n"
           "  wifi <ssid> <password>       store a network and join it\n"
           "  ps none|min|max              set Wi-Fi power saving (none may be refused with Bluetooth on)\n"
           "  load <ip> <port> <rate>      send <rate> UDP packets a second to the PC\n"
           "  load off\n"
           "  restart\n");
}

static void test_command(char *line)
{
    char *words[4] = {0};
    int   count    = 0;
    for (char *word = strtok(line, " \t"); word != NULL && count < 4; word = strtok(NULL, " \t")) {
        words[count++] = word;
    }
    if (count == 0) {
        return;
    }
    const char *command = words[0];
    if (strcmp(command, "help") == 0) {
        test_help();
    } else if (strcmp(command, "scan") == 0) {
        printf("[scan] looking for %d s\n", TEST_INQUIRY_UNITS * 128 / 100);
        gap_inquiry_start(TEST_INQUIRY_UNITS);
    } else if (strcmp(command, "connect") == 0) {
        bd_addr_t address;
        uint16_t  cid = 0;
        if (!test_parse_address(words[1], address)) {
            printf("connect <address>\n");
            return;
        }
        uint8_t status = hid_host_connect(address, HID_PROTOCOL_MODE_REPORT, &cid);
        printf("[hid] connecting to %s: status 0x%02x\n", bd_addr_to_str(address), status);
    } else if (strcmp(command, "stats") == 0) {
        test_print_stats(true);
    } else if (strcmp(command, "forget") == 0) {
        gap_delete_all_link_keys();
        printf("[bt] link keys deleted\n");
    } else if (strcmp(command, "addr") == 0) {
        bd_addr_t local;
        gap_local_bd_addr(local);
        if (count == 1) {
            printf("[addr] %s\n", bd_addr_to_str(local));
        } else if (strcmp(words[1], "set") == 0) {
            bd_addr_t address;
            if (!test_parse_address(words[2], address)) {
                printf("addr set <address>\n");
                return;
            }
            bool ok = test_nvs_set(TEST_NVS_ADDRESS, address, sizeof address, false);
            printf("[addr] %s %s; restarting\n", bd_addr_to_str(address), ok ? "stored" : "NOT stored");
            fflush(stdout);
            vTaskDelay(pdMS_TO_TICKS(100));
            esp_restart();
        } else if (strcmp(words[1], "clear") == 0) {
            test_nvs_set(TEST_NVS_ADDRESS, NULL, 0, false);
            printf("[addr] cleared; restarting\n");
            fflush(stdout);
            vTaskDelay(pdMS_TO_TICKS(100));
            esp_restart();
        }
    } else if (strcmp(command, "wifi") == 0) {
        if (count == 1) {
            test_wifi_status();
            return;
        }
        // The password isn't echoed or printed; it stays in NVS.
        bool ok = test_nvs_set(TEST_NVS_SSID, words[1], 0, true) &&
                  test_nvs_set(TEST_NVS_PASSWORD, count > 2 ? words[2] : "", 0, true);
        if (count > 2) {
            memset(words[2], 0, strlen(words[2]));
        }
        printf("[wifi] network \"%s\" %s\n", words[1], ok ? "stored" : "NOT stored");
        if (ok) {
            test_wifi_join();
        }
    } else if (strcmp(command, "ps") == 0) {
        wifi_ps_type_t ps = count > 1 && strcmp(words[1], "none") == 0  ? WIFI_PS_NONE
                            : count > 1 && strcmp(words[1], "max") == 0 ? WIFI_PS_MAX_MODEM
                                                                        : WIFI_PS_MIN_MODEM;
        esp_err_t err = esp_wifi_set_ps(ps);
        printf("[wifi] power saving %s: %s\n", count > 1 ? words[1] : "min", esp_err_to_name(err));
    } else if (strcmp(command, "load") == 0) {
        if (count == 2 && strcmp(words[1], "off") == 0) {
            test_load_rate = 0;
            printf("[load] off\n");
            return;
        }
        if (count < 4) {
            printf("load <ip> <port> <rate>  or  load off\n");
            return;
        }
        uint32_t rate = (uint32_t)strtoul(words[3], NULL, 10);
        if (rate > TEST_LOAD_MAX_RATE) {
            rate = TEST_LOAD_MAX_RATE;
        }
        test_load_ip   = inet_addr(words[1]);
        test_load_port = (uint16_t)strtoul(words[2], NULL, 10);
        test_load_rate = rate;
        printf("[load] %" PRIu32 " packets of %d bytes a second to %s:%u\n", rate, TEST_LOAD_SIZE,
               words[1], test_load_port);
    } else if (strcmp(command, "restart") == 0) {
        esp_restart();
    } else {
        printf("unknown command; type help\n");
    }
}

static void test_on_char(char c)
{
    if (c == '\r' || c == '\n') {
        if (test_line_length > 0) {
            putchar('\n');
            test_line[test_line_length] = '\0';
            test_command(test_line);
            memset(test_line, 0, sizeof test_line); // it may have held the Wi-Fi password
            test_line_length = 0;
        }
        return;
    }
    if ((c == '\b' || c == 0x7f) && test_line_length > 0) {
        test_line_length--;
        return;
    }
    if (test_line_length + 1 < sizeof test_line && c >= ' ') {
        test_line[test_line_length++] = c;
    }
}

// =============================================================================
// Entry point
// =============================================================================

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);

    printf("\nRoam BT ESP32 test (docs/esp32.md)\n");
    test_apply_address(); // before the Bluetooth controller starts

    btstack_stdio_init();
    btstack_init();

    // Bluetooth: Classic HID host as the Pico node sets it up (pairing
    // without a display, the node as central, controllers may reconnect).
    l2cap_init();
    sdp_init();
    sm_init();
    hid_host_init(test_descriptors, sizeof test_descriptors);
    hid_host_register_packet_handler(test_on_packet);
    gap_ssp_set_io_capability(SSP_IO_CAPABILITY_NO_INPUT_NO_OUTPUT);
    gap_ssp_set_auto_accept(1);
    gap_set_default_link_policy_settings(LM_LINK_POLICY_ENABLE_ROLE_SWITCH |
                                         LM_LINK_POLICY_ENABLE_SNIFF_MODE);
    hci_set_master_slave_policy(HCI_ROLE_MASTER);
    gap_connectable_control(1);
    test_hci_registration.callback = test_on_packet;
    hci_add_event_handler(&test_hci_registration);
    btstack_stdin_setup(test_on_char);

    btstack_run_loop_set_timer_handler(&test_stats_timer, test_on_stats_timer);
    btstack_run_loop_set_timer(&test_stats_timer, TEST_STATS_MS);
    btstack_run_loop_add_timer(&test_stats_timer);

    xTaskCreate(test_load_task, "load", 4096, NULL, tskIDLE_PRIORITY + 2, NULL);
    test_wifi_join();

    hci_power_control(HCI_POWER_ON);
    btstack_run_loop_execute();
}
