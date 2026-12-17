/*
 * Blueteeth ESP32 test firmware (docs/esp32.md).
 *
 * Answers the questions that decide whether an original ESP32 can be a
 * Wi-Fi-only node, before any porting:
 *
 *   1. HID: do PlayStation and Switch controllers (Classic) and Xbox
 *      controllers (LE, HID over GATT) pair, connect and reconnect by
 *      themselves (BTstack, the version the nodes run)?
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

#include "esp_log.h"
#include "sdkconfig.h"

#include "serial_link.h"
#include "status_led.h"
#if !CONFIG_IDF_TARGET_ESP32
#error "Only the original ESP32 has Classic Bluetooth (PlayStation and Switch controllers need it)"
#endif

// =============================================================================
// Constants
// =============================================================================

#define TEST_NVS_NAMESPACE "blueteeth-test"
#define TEST_NVS_ADDRESS   "bt_addr"
#define TEST_NVS_SSID      "ssid"
#define TEST_NVS_PASSWORD  "password"

enum {
    TEST_LINE_MAX        = 160,
    TEST_STATS_MS        = 5000, // how often connected controllers' report timing is printed
    TEST_INQUIRY_UNITS   = 8,    // × 1.28 s
    TEST_LE_SCAN_MS      = 10000, // lescan
    TEST_LE_PAIR_MS      = 30000, // lepair: how long to look for a device to pair with
    TEST_LE_SEEN_MAX     = 16,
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
    bool      le;   // an LE (HID over GATT) link: `cid` is the HIDS client's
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

// LE: the one controller being paired or connected, and what a scan has seen.
static btstack_packet_callback_registration_t test_sm_registration;
static btstack_timer_source_t                 test_le_scan_timer;
static uint8_t                                test_le_descriptors[TEST_DESCRIPTOR_SIZE];
static bool                                   test_le_scanning;
static bool                                   test_le_pairing; // connect to the first HID device seen
static bool                                   test_le_known;   // test_le_address is set
static bd_addr_t                              test_le_address;
static bd_addr_type_t                         test_le_type;
static hci_con_handle_t                       test_le_handle = HCI_CON_HANDLE_INVALID;
static bd_addr_t                              test_le_seen[TEST_LE_SEEN_MAX];
static int                                    test_le_seen_count;

// Wi-Fi, written by the event task and read by the console (single words).
static volatile bool     test_wifi_up;
static volatile uint32_t test_wifi_ip; // network order
static volatile uint32_t test_wifi_drops;
static bool              test_wifi_started;
static volatile int8_t   test_wifi_link;      // WIFI_STATUS link_status (protocol/tunnel.md §8)
static char              test_wifi_ssid[33];  // the stored network, "" if none
static volatile bool     test_wifi_scanning;
static bool              test_inquiring;      // a Classic `scan` is running
static btstack_timer_source_t test_led_timer;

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

static test_link_t *test_link_by_cid(bool le, uint16_t cid)
{
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        if (test_links[i].used && test_links[i].le == le && test_links[i].cid == cid) {
            return &test_links[i];
        }
    }
    return NULL;
}

static test_link_t *test_link_new(bool le, uint16_t cid)
{
    test_link_t *link = test_link_by_cid(le, cid);
    if (link != NULL) {
        return link;
    }
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        if (!test_links[i].used) {
            memset(&test_links[i], 0, sizeof test_links[i]);
            test_links[i].used = true;
            test_links[i].le   = le;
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
    say("[addr] stored address %02X:%02X:%02X:%02X:%02X:%02X: %s\n", address[0], address[1],
           address[2], address[3], address[4], address[5],
           err == ESP_OK ? "set for Bluetooth" : esp_err_to_name(err));
}

// =============================================================================
// Wi-Fi (question 3)
// =============================================================================

// WIFI_STATUS (protocol/tunnel.md §8), when the service is listening.
static void test_send_wifi_status(void)
{
    if (!link_up()) {
        return;
    }
    uint8_t payload[10 + 32];
    size_t  ssid = strlen(test_wifi_ssid);
    int8_t  rssi = 0;
    wifi_ap_record_t ap;
    if (test_wifi_up && esp_wifi_sta_get_ap_info(&ap) == ESP_OK) {
        rssi = ap.rssi;
    }
    uint32_t ip = test_wifi_up ? test_wifi_ip : 0; // network order: a.b.c.d in memory
    payload[0]  = ssid > 0;
    payload[1]  = (uint8_t)test_wifi_link;
    payload[2]  = (uint8_t)rssi;
    memcpy(payload + 3, &ip, 4);
    payload[7] = 0; // no tunnel over Wi-Fi in this test
    payload[8] = (uint8_t)ssid;
    memcpy(payload + 9, test_wifi_ssid, ssid);
    link_send(LINK_WIFI_STATUS, payload, (uint16_t)(9 + ssid));
}

// WIFI_SCAN_RESULT: strongest first, one entry per name, hidden ones left out.
static void test_send_scan_result(bool ok)
{
    enum { MOST = 24 };
    static wifi_ap_record_t found[40];
    uint16_t                count = sizeof found / sizeof found[0];
    if (!ok || esp_wifi_scan_get_ap_records(&count, found) != ESP_OK) {
        count = 0;
        ok    = false;
    }
    // Sort by signal (a handful of entries).
    for (int i = 1; i < count; i++) {
        for (int j = i; j > 0 && found[j].rssi > found[j - 1].rssi; j--) {
            wifi_ap_record_t swap = found[j];
            found[j]              = found[j - 1];
            found[j - 1]          = swap;
        }
    }
    static uint8_t payload[2 + MOST * (4 + 32)];
    size_t         at    = 2;
    int            shown = 0;
    for (int i = 0; i < count && shown < MOST; i++) {
        const char *name   = (const char *)found[i].ssid;
        size_t      length = strnlen(name, 32);
        bool        seen   = length == 0;
        for (int j = 0; j < i && !seen; j++) {
            seen = strncmp(name, (const char *)found[j].ssid, 32) == 0;
        }
        if (seen) {
            continue;
        }
        payload[at++] = (uint8_t)found[i].rssi;
        payload[at++] = found[i].authmode != WIFI_AUTH_OPEN;
        payload[at++] = found[i].primary;
        payload[at++] = (uint8_t)length;
        memcpy(payload + at, name, length);
        at += length;
        shown++;
    }
    payload[0] = ok ? 0 : 1;
    payload[1] = (uint8_t)shown;
    link_send(LINK_WIFI_SCAN_RESULT, payload, (uint16_t)at);
    say("[wifi] scan: %d network(s)\n", shown);
}

static void test_on_wifi_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    (void)arg;
    if (base == WIFI_EVENT && id == WIFI_EVENT_STA_START) {
        if (test_wifi_ssid[0] != '\0') {
            test_wifi_link = 1;
            esp_wifi_connect();
        }
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
        const wifi_event_sta_disconnected_t *event = data;
        if (test_wifi_up) {
            test_wifi_drops++;
        }
        test_wifi_up = false;
        switch (event->reason) {
        case WIFI_REASON_NO_AP_FOUND:
            test_wifi_link = -2;
            break;
        case WIFI_REASON_AUTH_FAIL:
        case WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT:
        case WIFI_REASON_HANDSHAKE_TIMEOUT:
            test_wifi_link = -3;
            break;
        default:
            test_wifi_link = 1;
            break;
        }
        say("[wifi] disconnected (reason %u)%s\n", event->reason,
            test_wifi_scanning ? "" : "; joining again");
        test_send_wifi_status();
        if (!test_wifi_scanning && test_wifi_ssid[0] != '\0') {
            esp_wifi_connect();
        }
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_SCAN_DONE) {
        const wifi_event_sta_scan_done_t *event = data;
        test_wifi_scanning                      = false;
        test_send_scan_result(event->status == 0);
        if (!test_wifi_up && test_wifi_ssid[0] != '\0') {
            esp_wifi_connect();
        }
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        const ip_event_got_ip_t *event = data;
        test_wifi_ip                   = event->ip_info.ip.addr;
        test_wifi_up                   = true;
        test_wifi_link                 = 3;
        say("[wifi] connected as " IPSTR "\n", IP2STR(&event->ip_info.ip));
        test_send_wifi_status();
    }
}

// Starts the Wi-Fi driver (station mode), once.
static void test_wifi_start(void)
{
    if (test_wifi_started) {
        return;
    }
    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());
    esp_netif_create_default_wifi_sta();
    wifi_init_config_t config = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&config));
    ESP_ERROR_CHECK(esp_wifi_set_storage(WIFI_STORAGE_RAM)); // the network lives in our NVS keys
    ESP_ERROR_CHECK(esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID, test_on_wifi_event, NULL));
    ESP_ERROR_CHECK(esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP, test_on_wifi_event, NULL));
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_start());
    test_wifi_started = true;
}

// Joins the stored network, if there is one. Called once at start and after
// `wifi <ssid> <password>`.
static void test_wifi_join(void)
{
    char ssid[33];
    char password[65];
    if (!test_nvs_get_string(TEST_NVS_SSID, ssid, sizeof ssid)) {
        test_wifi_ssid[0] = '\0';
        test_wifi_link    = 0;
        say("[wifi] no network stored: wifi <ssid> <password>, or from the window\n");
        if (test_wifi_started) {
            esp_wifi_disconnect();
        }
        test_send_wifi_status();
        return;
    }
    if (!test_nvs_get_string(TEST_NVS_PASSWORD, password, sizeof password)) {
        password[0] = '\0';
    }
    strncpy(test_wifi_ssid, ssid, sizeof test_wifi_ssid - 1);
    test_wifi_start();
    esp_wifi_disconnect();
    wifi_config_t config = {0};
    strncpy((char *)config.sta.ssid, ssid, sizeof config.sta.ssid);
    strncpy((char *)config.sta.password, password, sizeof config.sta.password);
    config.sta.threshold.authmode = password[0] != '\0' ? WIFI_AUTH_WPA2_PSK : WIFI_AUTH_OPEN;
    memset(password, 0, sizeof password);
    config.sta.pmf_cfg.capable    = true;
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &config));
    memset(&config, 0, sizeof config);
    test_wifi_link = 1;
    esp_wifi_connect();
    say("[wifi] joining \"%s\"\n", ssid);
    test_send_wifi_status();
}

static void test_wifi_status(void)
{
    if (!test_wifi_started) {
        say("[wifi] off (no network stored)\n");
        return;
    }
    wifi_ps_type_t ps = WIFI_PS_NONE;
    esp_wifi_get_ps(&ps);
    const char *ps_name = ps == WIFI_PS_NONE      ? "none"
                          : ps == WIFI_PS_MIN_MODEM ? "min modem"
                                                    : "max modem";
    if (!test_wifi_up) {
        say("[wifi] not connected; power save %s; drops %" PRIu32 "\n", ps_name, test_wifi_drops);
        return;
    }
    wifi_ap_record_t ap;
    int              rssi = esp_wifi_sta_get_ap_info(&ap) == ESP_OK ? ap.rssi : 0;
    uint32_t         ip   = test_wifi_ip;
    say("[wifi] connected as %u.%u.%u.%u, %d dBm, channel %u; power save %s; drops %" PRIu32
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
        say("[stats] %s%s: %" PRIu32 " reports in %d s (%.1f/s); gaps <=10 ms %" PRIu32
               ", <=20 %" PRIu32 ", <=50 %" PRIu32 ", >50 %" PRIu32 "; longest %" PRIu32 " ms\n",
               bd_addr_to_str(link->address), link->le ? " (LE)" : "", link->reports,
               TEST_STATS_MS / 1000,
               link->reports * 1000.0 / TEST_STATS_MS, link->gaps[0], link->gaps[1],
               link->gaps[2], link->gaps[3], link->longest_ms);
        link->reports    = 0;
        link->longest_ms = 0;
        memset(link->gaps, 0, sizeof link->gaps);
    }
    if (any || always) {
        say("[stats] Wi-Fi %s; load %" PRIu32 "/s, %" PRIu32 " sent, %" PRIu32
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
        say("[hid] incoming connection; accepting\n");
        hid_host_accept_connection(cid, HID_PROTOCOL_MODE_REPORT);
        break;
    }
    case HID_SUBEVENT_CONNECTION_OPENED: {
        bd_addr_t address;
        hid_subevent_connection_opened_get_bd_addr(packet, address);
        uint8_t status = hid_subevent_connection_opened_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            say("[hid] %s: connection failed, status 0x%02x\n", bd_addr_to_str(address), status);
            break;
        }
        uint16_t     cid  = hid_subevent_connection_opened_get_hid_cid(packet);
        test_link_t *link = test_link_new(false, cid);
        if (link != NULL) {
            bd_addr_copy(link->address, address);
        }
        say("[hid] %s connected (cid %u)\n", bd_addr_to_str(address), cid);
        break;
    }
    case HID_SUBEVENT_CONNECTION_CLOSED: {
        test_link_t *link =
            test_link_by_cid(false, hid_subevent_connection_closed_get_hid_cid(packet));
        if (link != NULL) {
            say("[hid] %s disconnected after %" PRIu32 " reports\n",
                   bd_addr_to_str(link->address), link->total);
            link->used = false;
        }
        break;
    }
    case HID_SUBEVENT_REPORT: {
        test_link_t *link = test_link_by_cid(false, hid_subevent_report_get_hid_cid(packet));
        if (link != NULL) {
            test_note_report(link);
        }
        break;
    }
    default:
        break;
    }
}

// =============================================================================
// Bluetooth LE: HID over GATT (Xbox controllers)
// =============================================================================

static void test_le_stop_scan(void)
{
    if (test_le_scanning) {
        gap_stop_scan();
        test_le_scanning = false;
    }
    btstack_run_loop_remove_timer(&test_le_scan_timer);
}

static void test_on_le_scan_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    test_le_stop_scan();
    say("[le] scan done%s\n", test_le_pairing ? "; no HID device found to pair with" : "");
    test_le_pairing = false;
}

static void test_le_scan(bool pair)
{
    test_le_stop_scan();
    test_le_seen_count = 0;
    test_le_pairing    = pair;
    gap_set_scan_parameters(1, 48, 48); // active: names come in scan responses
    gap_start_scan();
    test_le_scanning = true;
    uint32_t ms      = pair ? TEST_LE_PAIR_MS : TEST_LE_SCAN_MS;
    btstack_run_loop_set_timer_handler(&test_le_scan_timer, test_on_le_scan_timer);
    btstack_run_loop_set_timer(&test_le_scan_timer, ms);
    btstack_run_loop_add_timer(&test_le_scan_timer);
    say("[le] %s for %" PRIu32 " s\n", pair ? "looking for an LE HID device to pair with" : "scanning",
           ms / 1000);
}

static void test_le_connect(void)
{
    uint8_t status = gap_connect(test_le_address, test_le_type);
    say("[le] connecting to %s (%s): status 0x%02x\n", bd_addr_to_str(test_le_address),
           test_le_type == BD_ADDR_TYPE_LE_PUBLIC ? "public" : "random", status);
}

static void test_on_advertising(const uint8_t *packet)
{
    bd_addr_t address;
    gap_event_advertising_report_get_address(packet, address);
    const uint8_t *data   = gap_event_advertising_report_get_data(packet);
    uint8_t        length = gap_event_advertising_report_get_data_length(packet);
    bool           hid    = ad_data_contains_uuid16(length, data,
                                                    ORG_BLUETOOTH_SERVICE_HUMAN_INTERFACE_DEVICE);
    if (test_le_pairing) {
        if (!hid) {
            return;
        }
        test_le_stop_scan();
        test_le_pairing = false;
        bd_addr_copy(test_le_address, address);
        test_le_type  = (bd_addr_type_t)gap_event_advertising_report_get_address_type(packet);
        test_le_known = true;
        say("[le] found HID device %s\n", bd_addr_to_str(address));
        test_le_connect();
        return;
    }
    char                name[32] = "";
    ad_context_t        context;
    for (ad_iterator_init(&context, length, data); ad_iterator_has_more(&context);
         ad_iterator_next(&context)) {
        uint8_t type = ad_iterator_get_data_type(&context);
        if (type == BLUETOOTH_DATA_TYPE_COMPLETE_LOCAL_NAME ||
            type == BLUETOOTH_DATA_TYPE_SHORTENED_LOCAL_NAME) {
            uint8_t size = ad_iterator_get_data_len(&context);
            if (size > sizeof name - 1) {
                size = sizeof name - 1;
            }
            memcpy(name, ad_iterator_get_data(&context), size);
            name[size] = '\0';
        }
    }
    // Each device once per scan, unless its name only comes now (scan response).
    for (int i = 0; i < test_le_seen_count; i++) {
        if (bd_addr_cmp(test_le_seen[i], address) == 0 && name[0] == '\0') {
            return;
        }
    }
    if (test_le_seen_count < TEST_LE_SEEN_MAX) {
        bd_addr_copy(test_le_seen[test_le_seen_count++], address);
    }
    say("[le] %s %d dBm%s %s\n", bd_addr_to_str(address),
           (int8_t)gap_event_advertising_report_get_rssi(packet), hid ? " (HID)" : "", name);
}

static void test_on_gatt_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                               uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    if (hci_event_packet_get_type(packet) != HCI_EVENT_GATTSERVICE_META) {
        return;
    }
    switch (hci_event_gattservice_meta_get_subevent_code(packet)) {
    case GATTSERVICE_SUBEVENT_HID_SERVICE_CONNECTED: {
        uint8_t status = gattservice_subevent_hid_service_connected_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            say("[le] HID service not found, status 0x%02x\n", status);
            break;
        }
        uint16_t     cid  = gattservice_subevent_hid_service_connected_get_hids_cid(packet);
        test_link_t *link = test_link_new(true, cid);
        if (link != NULL) {
            bd_addr_copy(link->address, test_le_address);
        }
        say("[le] %s connected (HID over GATT)\n", bd_addr_to_str(test_le_address));
        // On the Pico nodes, Xbox controllers ask for 7.5 ms themselves; here
        // that never completed (BTstack's default 30 ms, latency 4 stayed),
        // so ask for it: 6 × 1.25 ms, no latency, 2 s supervision timeout.
        uint8_t update = gap_update_connection_parameters(test_le_handle, 6, 6, 0, 200);
        say("[le] asking for a 7.5 ms interval: status 0x%02x\n", update);
        break;
    }
    case GATTSERVICE_SUBEVENT_HID_SERVICE_DISCONNECTED: {
        test_link_t *link = test_link_by_cid(
            true, gattservice_subevent_hid_service_disconnected_get_hids_cid(packet));
        if (link != NULL) {
            say("[le] %s disconnected after %" PRIu32 " reports\n",
                   bd_addr_to_str(link->address), link->total);
            link->used = false;
        }
        break;
    }
    case GATTSERVICE_SUBEVENT_HID_REPORT: {
        test_link_t *link =
            test_link_by_cid(true, gattservice_subevent_hid_report_get_hids_cid(packet));
        if (link != NULL) {
            test_note_report(link);
        }
        break;
    }
    default:
        break;
    }
}

static void test_le_open_hid(hci_con_handle_t handle)
{
    uint16_t cid    = 0;
    uint8_t  status = hids_client_connect(handle, test_on_gatt_event, HID_PROTOCOL_MODE_REPORT, &cid);
    if (status != ERROR_CODE_SUCCESS) {
        say("[le] can't look for the HID service: 0x%02x\n", status);
    }
}

static void test_on_sm_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case SM_EVENT_JUST_WORKS_REQUEST:
        sm_just_works_confirm(sm_event_just_works_request_get_handle(packet));
        break;
    case SM_EVENT_NUMERIC_COMPARISON_REQUEST:
        sm_numeric_comparison_confirm(sm_event_numeric_comparison_request_get_handle(packet));
        break;
    case SM_EVENT_PAIRING_COMPLETE:
        if (sm_event_pairing_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            say("[le] paired (bonded)\n");
            test_le_open_hid(sm_event_pairing_complete_get_handle(packet));
        } else {
            say("[le] pairing failed: status 0x%02x, reason %u\n",
                   sm_event_pairing_complete_get_status(packet),
                   sm_event_pairing_complete_get_reason(packet));
        }
        break;
    case SM_EVENT_REENCRYPTION_COMPLETE:
        if (sm_event_reencryption_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            say("[le] encrypted with the stored key\n");
            test_le_open_hid(sm_event_reencryption_complete_get_handle(packet));
        } else {
            say("[le] stored key refused (0x%02x); pairing again\n",
                   sm_event_reencryption_complete_get_status(packet));
            sm_request_pairing(sm_event_reencryption_complete_get_handle(packet));
        }
        break;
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
            say("[bt] up as %s; type help\n", bd_addr_to_str(local));
        }
        break;
    case HCI_EVENT_PIN_CODE_REQUEST: {
        // Legacy pairing (some Switch controllers): the PIN the Pico node answers.
        bd_addr_t address;
        hci_event_pin_code_request_get_bd_addr(packet, address);
        say("[bt] %s asked for a legacy PIN; answering 0000\n", bd_addr_to_str(address));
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
        say("[scan] %s class 0x%06" PRIx32 "%s %s\n", bd_addr_to_str(address), cod,
               input ? " (input device)" : "", name);
        break;
    }
    case GAP_EVENT_INQUIRY_COMPLETE:
        test_inquiring = false;
        say("[scan] done\n");
        break;
    case GAP_EVENT_ADVERTISING_REPORT:
        if (test_le_scanning) {
            test_on_advertising(packet);
        }
        break;
    case HCI_EVENT_LE_META:
        if (hci_event_le_meta_get_subevent_code(packet) == HCI_SUBEVENT_LE_CONNECTION_UPDATE_COMPLETE) {
            // Devices often ask for a different interval just after connecting.
            uint16_t interval = hci_subevent_le_connection_update_complete_get_conn_interval(packet);
            say("[le] interval now %u.%02u ms, latency %u (status 0x%02x)\n",
                   (unsigned)(interval * 125 / 100), (unsigned)(interval * 125 % 100),
                   (unsigned)hci_subevent_le_connection_update_complete_get_conn_latency(packet),
                   hci_subevent_le_connection_update_complete_get_status(packet));
        }
        break;
    case HCI_EVENT_META_GAP:
        if (hci_event_gap_meta_get_subevent_code(packet) == GAP_SUBEVENT_LE_CONNECTION_COMPLETE &&
            gap_subevent_le_connection_complete_get_role(packet) == HCI_ROLE_MASTER) {
            uint8_t status = gap_subevent_le_connection_complete_get_status(packet);
            if (status != ERROR_CODE_SUCCESS) {
                say("[le] connection failed: 0x%02x\n", status);
                break;
            }
            test_le_handle = gap_subevent_le_connection_complete_get_connection_handle(packet);
            uint16_t interval = gap_subevent_le_connection_complete_get_conn_interval(packet);
            say("[le] connected, interval %u.%02u ms, latency %u; securing the link\n",
                   (unsigned)(interval * 125 / 100), (unsigned)(interval * 125 % 100),
                   (unsigned)gap_subevent_le_connection_complete_get_conn_latency(packet));
            sm_request_pairing(test_le_handle); // re-encrypts if bonded, else pairs
        }
        break;
    case HCI_EVENT_DISCONNECTION_COMPLETE:
        if (hci_event_disconnection_complete_get_connection_handle(packet) == test_le_handle) {
            test_le_handle = HCI_CON_HANDLE_INVALID;
            say("[le] link closed (reason 0x%02x); waiting for it to come back\n",
                   hci_event_disconnection_complete_get_reason(packet));
            if (test_le_known) {
                test_le_connect(); // completes when the controller advertises again
            }
        }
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
    say("Commands:\n"
           "  scan                         look for Classic devices (put a controller in pairing mode)\n"
           "  connect <address>            pair with / connect to a Classic controller\n"
           "  lescan                       list LE devices nearby for 10 s\n"
           "  lepair                       pair with the first LE HID device seen (Xbox: hold its pair button)\n"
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
        say("[scan] looking for %d s\n", TEST_INQUIRY_UNITS * 128 / 100);
        gap_inquiry_start(TEST_INQUIRY_UNITS);
        test_inquiring = true;
    } else if (strcmp(command, "lescan") == 0) {
        test_le_scan(false);
    } else if (strcmp(command, "lepair") == 0) {
        test_le_scan(true);
    } else if (strcmp(command, "connect") == 0) {
        bd_addr_t address;
        uint16_t  cid = 0;
        if (!test_parse_address(words[1], address)) {
            say("connect <address>\n");
            return;
        }
        uint8_t status = hid_host_connect(address, HID_PROTOCOL_MODE_REPORT, &cid);
        say("[hid] connecting to %s: status 0x%02x\n", bd_addr_to_str(address), status);
    } else if (strcmp(command, "stats") == 0) {
        test_print_stats(true);
    } else if (strcmp(command, "forget") == 0) {
        gap_delete_all_link_keys();
        for (int i = 0; i < le_device_db_max_count(); i++) {
            le_device_db_remove(i);
        }
        test_le_known = false;
        say("[bt] link keys deleted (Classic and LE)\n");
    } else if (strcmp(command, "addr") == 0) {
        bd_addr_t local;
        gap_local_bd_addr(local);
        if (count == 1) {
            say("[addr] %s\n", bd_addr_to_str(local));
        } else if (strcmp(words[1], "set") == 0) {
            bd_addr_t address;
            if (!test_parse_address(words[2], address)) {
                say("addr set <address>\n");
                return;
            }
            bool ok = test_nvs_set(TEST_NVS_ADDRESS, address, sizeof address, false);
            say("[addr] %s %s; restarting\n", bd_addr_to_str(address), ok ? "stored" : "NOT stored");
            fflush(stdout);
            vTaskDelay(pdMS_TO_TICKS(100));
            esp_restart();
        } else if (strcmp(words[1], "clear") == 0) {
            test_nvs_set(TEST_NVS_ADDRESS, NULL, 0, false);
            say("[addr] cleared; restarting\n");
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
        say("[wifi] network \"%s\" %s\n", words[1], ok ? "stored" : "NOT stored");
        if (ok) {
            test_wifi_join();
        }
    } else if (strcmp(command, "ps") == 0) {
        wifi_ps_type_t ps = count > 1 && strcmp(words[1], "none") == 0  ? WIFI_PS_NONE
                            : count > 1 && strcmp(words[1], "max") == 0 ? WIFI_PS_MAX_MODEM
                                                                        : WIFI_PS_MIN_MODEM;
        esp_err_t err = esp_wifi_set_ps(ps);
        say("[wifi] power saving %s: %s\n", count > 1 ? words[1] : "min", esp_err_to_name(err));
    } else if (strcmp(command, "load") == 0) {
        if (count == 2 && strcmp(words[1], "off") == 0) {
            test_load_rate = 0;
            say("[load] off\n");
            return;
        }
        if (count < 4) {
            say("load <ip> <port> <rate>  or  load off\n");
            return;
        }
        uint32_t rate = (uint32_t)strtoul(words[3], NULL, 10);
        if (rate > TEST_LOAD_MAX_RATE) {
            rate = TEST_LOAD_MAX_RATE;
        }
        test_load_ip   = inet_addr(words[1]);
        test_load_port = (uint16_t)strtoul(words[2], NULL, 10);
        test_load_rate = rate;
        say("[load] %" PRIu32 " packets of %d bytes a second to %s:%u\n", rate, TEST_LOAD_SIZE,
               words[1], test_load_port);
    } else if (strcmp(command, "restart") == 0) {
        esp_restart();
    } else {
        say("unknown command; type help\n");
    }
}

static void test_on_char(char c)
{
    if (link_on_byte((uint8_t)c)) {
        return;
    }
    if (c == '\r' || c == '\n') {
        if (test_line_length > 0) {
            link_stop(); // someone is typing: the service has let go of the port
            if (!link_up()) {
                putchar('\n');
            }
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
// The service, over the console port (serial_link.h)
// =============================================================================

// Firmware version in HELLO: the Pico nodes' current one, so the service
// offers Wi-Fi setup and scans (0.8.2, 0.8.3 and later). NODE_BOARD says
// it's an ESP32 that takes no updates over the link.
static const uint8_t TEST_FIRMWARE[3] = {0, 11, 25};
static const char    TEST_BOARD[]     = "esp32_atom_u";

static void test_on_frame(uint8_t kind, const uint8_t *payload, uint16_t length)
{
    switch (kind) {
    case LINK_PING:
        if (length >= 4) {
            uint8_t  pong[8];
            uint32_t now = link_now_us();
            memcpy(pong, payload, 4);
            memcpy(pong + 4, &now, 4); // little-endian, like the ESP32
            link_send(LINK_PONG, pong, sizeof pong);
        }
        break;
    case LINK_SYNC: {
        uint8_t hello[8] = {1, 0, TEST_FIRMWARE[0], TEST_FIRMWARE[1], TEST_FIRMWARE[2],
                            TEST_MAX_LINKS, (uint8_t)LINK_MAX_PAYLOAD,
                            (uint8_t)(LINK_MAX_PAYLOAD >> 8)};
        link_send(LINK_HELLO, hello, sizeof hello);
        uint8_t board[2 + sizeof TEST_BOARD];
        board[0] = 0; // no updates over the link
        board[1] = (uint8_t)(sizeof TEST_BOARD - 1);
        memcpy(board + 2, TEST_BOARD, sizeof TEST_BOARD - 1);
        link_send(LINK_NODE_BOARD, board, (uint16_t)(2 + sizeof TEST_BOARD - 1));
        test_send_wifi_status();
        say("[link] the service is connected; this console now goes to its log\n");
        break;
    }
    case LINK_WIFI_SETUP: {
        // ssid_len, ssid, pass_len, password. The password isn't echoed,
        // logged or kept outside NVS; the frame buffer is wiped after this.
        uint8_t status = 1;
        if (length >= 1 && payload[0] <= 32 && length >= 2 + payload[0]) {
            uint8_t ssid_length = payload[0];
            uint8_t pass_length = payload[1 + ssid_length];
            if (length >= 2 + ssid_length + pass_length && pass_length <= 63) {
                char ssid[33]     = {0};
                char password[64] = {0};
                memcpy(ssid, payload + 1, ssid_length);
                memcpy(password, payload + 2 + ssid_length, pass_length);
                bool ok;
                if (ssid_length == 0) {
                    ok = test_nvs_set(TEST_NVS_SSID, NULL, 0, false) &&
                         test_nvs_set(TEST_NVS_PASSWORD, NULL, 0, false);
                } else {
                    ok = test_nvs_set(TEST_NVS_SSID, ssid, 0, true) &&
                         test_nvs_set(TEST_NVS_PASSWORD, password, 0, true);
                }
                memset(password, 0, sizeof password);
                status = ok ? 0 : 1;
                link_send(LINK_WIFI_SETUP_DONE, &status, 1);
                if (ok) {
                    say("[wifi] network %s from the window\n", ssid_length ? "set" : "forgotten");
                    test_wifi_join();
                }
                return;
            }
        }
        link_send(LINK_WIFI_SETUP_DONE, &status, 1);
        break;
    }
    case LINK_WIFI_SCAN: {
        test_wifi_start();
        test_wifi_scanning = true;
        if (!test_wifi_up) {
            esp_wifi_disconnect(); // a join in progress blocks scanning
        }
        if (esp_wifi_scan_start(NULL, false) != ESP_OK) {
            test_wifi_scanning = false;
            test_send_scan_result(false);
        }
        break;
    }
    default:
        break; // everything else is for real nodes
    }
}

// The status light follows pairing and connections.
static void test_on_led_timer(btstack_timer_source_t *timer)
{
    bool connected = false;
    for (int i = 0; i < TEST_MAX_LINKS; i++) {
        connected = connected || test_links[i].used;
    }
    status_led_set(test_le_pairing || test_inquiring ? LED_PAIRING
                   : connected                       ? LED_CONNECTED
                                                     : LED_STANDBY);
    btstack_run_loop_set_timer(timer, 100);
    btstack_run_loop_add_timer(timer);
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

    say("\nBlueteeth ESP32 test (docs/esp32.md)\n");
    test_apply_address(); // before the Bluetooth controller starts
    link_init(test_on_frame);
    esp_log_set_vprintf(link_vprintf);
    status_led_start();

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
    gatt_client_init();
    hids_client_init(test_le_descriptors, sizeof test_le_descriptors);
    sm_set_io_capabilities(IO_CAPABILITY_NO_INPUT_NO_OUTPUT);
    sm_set_authentication_requirements(SM_AUTHREQ_SECURE_CONNECTION | SM_AUTHREQ_BONDING);
    test_sm_registration.callback = test_on_sm_event;
    sm_add_event_handler(&test_sm_registration);
    test_hci_registration.callback = test_on_packet;
    hci_add_event_handler(&test_hci_registration);
    btstack_stdin_setup(test_on_char);

    btstack_run_loop_set_timer_handler(&test_stats_timer, test_on_stats_timer);
    btstack_run_loop_set_timer(&test_stats_timer, TEST_STATS_MS);
    btstack_run_loop_add_timer(&test_stats_timer);
    btstack_run_loop_set_timer_handler(&test_led_timer, test_on_led_timer);
    btstack_run_loop_set_timer(&test_led_timer, 100);
    btstack_run_loop_add_timer(&test_led_timer);

    xTaskCreate(test_load_task, "load", 4096, NULL, tskIDLE_PRIORITY + 2, NULL);
    test_wifi_join();

    hci_power_control(HCI_POWER_ON);
    btstack_run_loop_execute();
}
