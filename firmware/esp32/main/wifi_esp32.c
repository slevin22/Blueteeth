/*
 * Wi-Fi on the ESP32 node (wifi.h), on esp_wifi. As on the Pico: the network
 * is stored with BTstack's TLV (NVS here) under the same tag, joined with
 * power saving off, retried after failures, and watched from a 1 s timer on
 * the run loop; ESP-IDF's event task only records what happened. ESP-IDF
 * picks WPA2 or WPA3 by itself, so the Pico's mode cycling isn't needed.
 *
 * The setup network (node_page.c) is the ESP32's access point, WPA2, with
 * ESP-IDF's own DHCP server stopped: setup_net.c answers DHCP and DNS.
 */

#include "report_log.h"
#include "wifi.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "btstack.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "esp_netif_net_stack.h"
#include "esp_wifi.h"
#include "lwip/ip4_addr.h"
#include "lwip/netif.h"
#include "net_link.h"
#include "node_page.h"
#include "pico/cyw43_arch.h"
#include "private/esp_coexist_internal.h" // coex_enable: no public call does this
#include "tunnel_node.h"
#include "usb_link.h"
#include "wifi_change.h"
#include "wifi_store.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    WIFI_CHECK_MS        = 1000,
    WIFI_RETRY_MS        = 3000,  // after a failure (the Pico waits 10 s; joins are quicker here)
    WIFI_JOIN_TIMEOUT_MS = 30000,
    WIFI_SETUP_AFTER_MS  = 3 * 60 * 1000,
    WIFI_RECORDS         = 40,
};

// =============================================================================
// State
// =============================================================================

static esp_netif_t *wifi_sta;
static esp_netif_t *wifi_ap;

// Written by ESP-IDF's event task, read on the run loop.
static volatile int      wifi_event_status = CYW43_LINK_DOWN;
static volatile bool     wifi_event_scan_done;
static volatile bool     wifi_event_scan_ok;
static volatile uint32_t wifi_event_ip; // network order

static bool                   wifi_configured;
static char                   wifi_ssid[WIFI_MAX_SSID + 1];
static int                    wifi_last_status = CYW43_LINK_DOWN;
static uint32_t               wifi_retry_at_ms;
static uint32_t               wifi_join_started_ms;
static btstack_timer_source_t wifi_timer;
static bool                   wifi_scanning;
static bool                   wifi_paused;
static bool                   wifi_ap_on;
static bool                   wifi_radio_on; // esp_wifi_start'ed
static uint32_t               wifi_up_ms;
static wifi_network_seen_t    wifi_seen[WIFI_SCAN_MAX];
static int                    wifi_seen_count;

// =============================================================================
// Helpers
// =============================================================================

static const char *wifi_status_text(int status)
{
    switch (status) {
    case CYW43_LINK_DOWN:    return "not joined";
    case CYW43_LINK_JOIN:    return "joining";
    case CYW43_LINK_NOIP:    return "joined, waiting for an address";
    case CYW43_LINK_UP:      return "connected";
    case CYW43_LINK_FAIL:    return "join failed";
    case CYW43_LINK_NONET:   return "network not found";
    case CYW43_LINK_BADAUTH: return "wrong password";
    default:                 return "unknown";
    }
}

// The radio is shared with Bluetooth: started only while a network is set,
// a scan runs or the setup network is up, so a node on USB with no Wi-Fi
// gives Bluetooth all of it.
static void wifi_radio(bool on)
{
    if (on == wifi_radio_on) {
        return;
    }
    if (on) {
        esp_err_t err = esp_wifi_start();
        if (err != ESP_OK) {
            printf("[wifi] can't start the radio (%s)\n", esp_err_to_name(err));
            return;
        }
        // Power saving adds tens of ms of latency (gui-plan §5.6: off).
        esp_wifi_set_ps(WIFI_PS_NONE);
        printf("[wifi] radio on\n");
    } else {
        esp_wifi_stop();
        wifi_event_status = CYW43_LINK_DOWN;
        printf("[wifi] radio off (not needed)\n");
    }
    wifi_radio_on = on;
}

// The radio on if anything needs it, else off.
static void wifi_radio_settle(void)
{
    wifi_radio(wifi_configured || wifi_scanning || wifi_ap_on);
}

static void wifi_leave(void)
{
    esp_wifi_disconnect();
    wifi_event_status = CYW43_LINK_DOWN;
}

// Starts joining the stored network. The password is wiped after.
static void wifi_join(void)
{
    wifi_network_t network;
    if (!wifi_change_network(&network)) {
        wifi_configured = false;
        return;
    }
    wifi_config_t config;
    memset(&config, 0, sizeof config);
    memcpy(config.sta.ssid, network.ssid, network.ssid_length);
    memcpy(config.sta.password, network.password, network.password_length);
    config.sta.threshold.authmode = network.password_length > 0 ? WIFI_AUTH_WPA2_PSK : WIFI_AUTH_OPEN;
    config.sta.pmf_cfg.capable    = true;
    config.sta.sae_pwe_h2e        = WPA3_SAE_PWE_BOTH;
    // The strongest access point of the name. By default ESP-IDF joins the
    // first one it finds, lowest channel first, however weak.
    config.sta.scan_method = WIFI_ALL_CHANNEL_SCAN;
    config.sta.sort_method = WIFI_CONNECT_AP_BY_SIGNAL;
    memcpy(wifi_ssid, network.ssid, network.ssid_length);
    wifi_ssid[network.ssid_length] = '\0';
    bool secured                   = network.password_length > 0;
    memset(&network, 0, sizeof network);
    wifi_configured = true;
    wifi_radio(true);

    esp_err_t err = esp_wifi_set_config(WIFI_IF_STA, &config);
    memset(&config, 0, sizeof config);
    if (err == ESP_OK) {
        wifi_event_status = CYW43_LINK_JOIN;
        err               = esp_wifi_connect();
    }
    wifi_join_started_ms = btstack_run_loop_get_time_ms();
    if (err != ESP_OK) {
        printf("[wifi] can't start joining (%s)\n", esp_err_to_name(err));
    } else {
        report_log_private("[wifi] the stored network is \"%s\"", wifi_ssid);
        printf("[wifi] joining it (%s)\n", secured ? "WPA2/WPA3" : "open");
    }
}

// A change of network asked for from the window (wifi_change.h).
static void wifi_look_at_change(void)
{
    switch (wifi_change_next(btstack_run_loop_get_time_ms(), wifi_event_status,
                             usb_link_service_present() || !net_link_configured())) {
    case WIFI_CHANGE_NOTHING:
        return;
    case WIFI_CHANGE_KEEP:
        break;
    case WIFI_CHANGE_TRY:
    case WIFI_CHANGE_JOIN:
    case WIFI_CHANGE_GO_BACK:
        net_link_restart("changing the Wi-Fi network");
        wifi_leave();
        wifi_last_status = CYW43_LINK_DOWN;
        wifi_join();
        if (!wifi_configured) { // back to none
            wifi_ssid[0] = '\0';
            wifi_radio_settle();
        }
        tunnel_node_wifi_changed();
        break;
    }
    tunnel_node_send_wifi_change();
}

static void wifi_sort_seen(void)
{
    for (int i = 1; i < wifi_seen_count; i++) {
        wifi_network_seen_t item = wifi_seen[i];
        int                 j    = i - 1;
        while (j >= 0 && wifi_seen[j].rssi < item.rssi) {
            wifi_seen[j + 1] = wifi_seen[j];
            j--;
        }
        wifi_seen[j + 1] = item;
    }
}

// The scan's access points: the strongest per name, hidden ones left out.
static void wifi_take_scan(void)
{
    uint16_t          count   = WIFI_RECORDS;
    wifi_ap_record_t *records = calloc(WIFI_RECORDS, sizeof *records); // only while sorting
    wifi_seen_count           = 0;
    if (records == NULL || esp_wifi_scan_get_ap_records(&count, records) != ESP_OK) {
        count = 0;
        esp_wifi_clear_ap_list();
    }
    for (int r = 0; r < count; r++) {
        const char *name   = (const char *)records[r].ssid;
        size_t      length = strnlen(name, WIFI_MAX_SSID);
        if (length == 0) {
            continue;
        }
        int found = -1;
        for (int i = 0; i < wifi_seen_count && found < 0; i++) {
            if (strcmp(wifi_seen[i].ssid, name) == 0) {
                found = i;
            }
        }
        if (found >= 0) {
            if (records[r].rssi > wifi_seen[found].rssi) {
                wifi_seen[found].rssi    = records[r].rssi;
                wifi_seen[found].channel = records[r].primary;
            }
        } else if (wifi_seen_count < WIFI_SCAN_MAX) {
            wifi_network_seen_t *seen = &wifi_seen[wifi_seen_count++];
            memcpy(seen->ssid, name, length);
            seen->ssid[length] = '\0';
            seen->rssi         = records[r].rssi;
            seen->channel      = records[r].primary;
            seen->secured      = records[r].authmode != WIFI_AUTH_OPEN;
        }
    }
    free(records);
    wifi_sort_seen();
}

// =============================================================================
// ESP-IDF events (its event task: record only)
// =============================================================================

static void wifi_on_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    (void)arg;
    if (base == WIFI_EVENT && id == WIFI_EVENT_STA_CONNECTED) {
        wifi_event_status = CYW43_LINK_NOIP;
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
        const wifi_event_sta_disconnected_t *event = data;
        switch (event->reason) {
        case WIFI_REASON_NO_AP_FOUND:
        case WIFI_REASON_NO_AP_FOUND_W_COMPATIBLE_SECURITY:
        case WIFI_REASON_NO_AP_FOUND_IN_AUTHMODE_THRESHOLD:
        case WIFI_REASON_NO_AP_FOUND_IN_RSSI_THRESHOLD:
            wifi_event_status = CYW43_LINK_NONET;
            break;
        case WIFI_REASON_AUTH_FAIL:
        case WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT:
        case WIFI_REASON_HANDSHAKE_TIMEOUT:
        case WIFI_REASON_MIC_FAILURE:
            wifi_event_status = CYW43_LINK_BADAUTH;
            break;
        case WIFI_REASON_ASSOC_LEAVE:
            wifi_event_status = CYW43_LINK_DOWN; // we left
            break;
        default:
            wifi_event_status = CYW43_LINK_FAIL;
            break;
        }
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_SCAN_DONE) {
        const wifi_event_sta_scan_done_t *event = data;
        wifi_event_scan_ok                      = event->status == 0;
        wifi_event_scan_done                    = true;
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        const ip_event_got_ip_t *event = data;
        wifi_event_ip                  = event->ip_info.ip.addr;
        wifi_event_status              = CYW43_LINK_UP;
    } else if (base == IP_EVENT && id == IP_EVENT_STA_LOST_IP) {
        wifi_event_status = CYW43_LINK_NOIP;
    }
}

// =============================================================================
// The run loop's view
// =============================================================================

static void wifi_on_timer(btstack_timer_source_t *timer)
{
    if (wifi_scanning && wifi_event_scan_done) {
        wifi_scanning        = false;
        wifi_event_scan_done = false;
        bool ok              = wifi_event_scan_ok;
        if (ok) {
            wifi_take_scan();
        }
        printf("[wifi] scan found %d network(s)\n", wifi_seen_count);
        tunnel_node_wifi_scan_done(ok);
        node_page_scan_done(ok);
        wifi_retry_at_ms = btstack_run_loop_get_time_ms(); // resume joining
        wifi_radio_settle();
    }
    if (!wifi_scanning && !wifi_paused) {
        wifi_look_at_change();
    }
    if (wifi_configured && !wifi_scanning && !wifi_paused) {
        int      status = wifi_event_status;
        uint32_t now    = btstack_run_loop_get_time_ms();
        if (status == CYW43_LINK_UP) {
            wifi_up_ms = now;
        }
        if (status != wifi_last_status) {
            wifi_last_status = status;
            if (status == CYW43_LINK_UP) {
                // Power saving adds tens of ms of latency (gui-plan §5.6: off).
                esp_wifi_set_ps(WIFI_PS_NONE);
                uint32_t ip = wifi_event_ip;
                printf("[wifi] connected as %u.%u.%u.%u\n", (unsigned)(ip & 0xff),
                       (unsigned)(ip >> 8 & 0xff), (unsigned)(ip >> 16 & 0xff), (unsigned)(ip >> 24));
            } else {
                printf("[wifi] %s\n", wifi_status_text(status));
            }
            tunnel_node_wifi_changed();
            if (status < 0 || status == CYW43_LINK_DOWN) {
                wifi_retry_at_ms = now + WIFI_RETRY_MS;
            }
        }
        bool joining = status == CYW43_LINK_JOIN || status == CYW43_LINK_NOIP;
        if (joining && (int32_t)(now - wifi_join_started_ms) >= WIFI_JOIN_TIMEOUT_MS) {
            printf("[wifi] still %s after %d s; starting again\n", wifi_status_text(status),
                   WIFI_JOIN_TIMEOUT_MS / 1000);
            wifi_leave();
            wifi_join();
        }
        bool failed = status < 0 || status == CYW43_LINK_DOWN;
        if (failed && (int32_t)(now - wifi_retry_at_ms) >= 0) {
            wifi_join();
            wifi_retry_at_ms = now + WIFI_RETRY_MS;
        }
    }
    btstack_run_loop_set_timer(timer, WIFI_CHECK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API
// =============================================================================

void wifi_init(void)
{
    wifi_sta = esp_netif_create_default_wifi_sta();
    wifi_ap  = esp_netif_create_default_wifi_ap();
    // The setup network's DHCP and DNS are setup_net.c's, on 192.168.4.1
    // as on the Pico's access point.
    esp_netif_dhcps_stop(wifi_ap);
    esp_netif_ip_info_t ap_ip;
    memset(&ap_ip, 0, sizeof ap_ip);
    IP4_ADDR(&ap_ip.ip, 192, 168, 4, 1);
    IP4_ADDR(&ap_ip.gw, 192, 168, 4, 1);
    IP4_ADDR(&ap_ip.netmask, 255, 255, 255, 0);
    esp_netif_set_ip_info(wifi_ap, &ap_ip);

    wifi_init_config_t config = WIFI_INIT_CONFIG_DEFAULT();
    esp_wifi_init(&config);
    esp_wifi_set_storage(WIFI_STORAGE_RAM); // the network lives in our TLV only
    esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID, wifi_on_event, NULL);
    esp_event_handler_register(IP_EVENT, ESP_EVENT_ANY_ID, wifi_on_event, NULL);
    esp_wifi_set_mode(WIFI_MODE_STA);
    wifi_change_init();
    wifi_join(); // starts the radio if a network is set
    btstack_run_loop_set_timer_handler(&wifi_timer, &wifi_on_timer);
    btstack_run_loop_set_timer(&wifi_timer, WIFI_CHECK_MS);
    btstack_run_loop_add_timer(&wifi_timer);
}

bool wifi_set(const char *ssid, const char *password)
{
    if (!wifi_store_save(ssid, password)) {
        return false;
    }
    wifi_change_cancel();
    wifi_leave();
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_join();
    tunnel_node_wifi_changed();
    return true;
}

bool wifi_debug_set_mode(int index)
{
    (void)index;
    printf("[wifi] the ESP32 picks WPA2 or WPA3 by itself; there's no mode to set\n");
    return false;
}

void wifi_debug_rejoin(void)
{
    wifi_leave();
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_join();
}

void wifi_forget(void)
{
    wifi_change_cancel();
    wifi_store_forget();
    wifi_leave();
    wifi_configured  = false;
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_ssid[0]     = '\0';
    wifi_radio_settle();
    tunnel_node_wifi_changed();
}

bool wifi_scan_start(void)
{
    if (wifi_scanning) {
        return true;
    }
    wifi_radio(true);
    if (wifi_event_status != CYW43_LINK_UP) {
        wifi_leave(); // a join in progress blocks scanning
    }
    wifi_event_scan_done = false;
    esp_err_t err        = esp_wifi_scan_start(NULL, false);
    if (err != ESP_OK) {
        printf("[wifi] can't start a scan (%s)\n", esp_err_to_name(err));
        wifi_radio_settle();
        return false;
    }
    wifi_scanning = true;
    return true;
}

void wifi_pause(bool paused)
{
    if (paused == wifi_paused) {
        return;
    }
    wifi_paused = paused;
    if (paused) {
        wifi_leave();
        printf("[wifi] paused for Wi-Fi setup\n");
    } else {
        wifi_retry_at_ms = btstack_run_loop_get_time_ms();
        printf("[wifi] resumed\n");
    }
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_up_ms       = btstack_run_loop_get_time_ms();
}

const char *wifi_setup_refused(void)
{
    if (!wifi_configured) {
        return NULL;
    }
    if (wifi_event_status == CYW43_LINK_UP) {
        return "Wi-Fi is connected; change it from the Blueteeth window";
    }
    if (btstack_run_loop_get_time_ms() - wifi_up_ms < WIFI_SETUP_AFTER_MS) {
        return "the stored network may still come back; try again after 3 minutes without Wi-Fi";
    }
    return NULL;
}

int wifi_scan_results(const wifi_network_seen_t **networks)
{
    *networks = wifi_seen;
    return wifi_seen_count;
}

void wifi_get_state(wifi_state_t *state)
{
    memset(state, 0, sizeof *state);
    state->configured = wifi_configured;
    if (!wifi_configured) {
        state->link_status = CYW43_LINK_DOWN;
        return;
    }
    int status         = wifi_event_status;
    state->link_status = (int8_t)status;
    memcpy(state->ssid, wifi_ssid, sizeof state->ssid);
    if (status == CYW43_LINK_UP) {
        wifi_ap_record_t ap;
        if (esp_wifi_sta_get_ap_info(&ap) == ESP_OK) {
            state->rssi    = ap.rssi > 0 ? 0 : ap.rssi;
            state->channel = ap.primary;
        }
        uint32_t ip = wifi_event_ip;
        memcpy(state->ip, &ip, 4); // network order: a.b.c.d
    }
}

bool wifi_ap_start(const char *ssid, const char *password)
{
    wifi_config_t config;
    memset(&config, 0, sizeof config);
    size_t length = strnlen(ssid, sizeof config.ap.ssid);
    memcpy(config.ap.ssid, ssid, length);
    config.ap.ssid_len       = (uint8_t)length;
    memcpy(config.ap.password, password, strnlen(password, sizeof config.ap.password - 1));
    config.ap.authmode       = WIFI_AUTH_WPA2_PSK;
    config.ap.pmf_cfg.capable = true;
    config.ap.max_connection = 2;
    config.ap.channel        = 6;
    if (esp_wifi_set_mode(WIFI_MODE_APSTA) != ESP_OK ||
        esp_wifi_set_config(WIFI_IF_AP, &config) != ESP_OK) {
        memset(&config, 0, sizeof config);
        esp_wifi_set_mode(WIFI_MODE_STA);
        return false;
    }
    memset(&config, 0, sizeof config);
    wifi_ap_on = true;
    wifi_radio(true);
    return true;
}

void wifi_ap_stop(void)
{
    if (wifi_ap_on) {
        esp_wifi_set_mode(WIFI_MODE_STA);
        wifi_ap_on = false;
    }
    wifi_radio_settle();
    netif_set_default(esp_netif_get_netif_impl(wifi_sta));
}

struct netif *wifi_ap_netif(void)
{
    return esp_netif_get_netif_impl(wifi_ap);
}

void wifi_timed_sharing(bool on)
{
    static bool off; // on when Bluetooth starts
    if (on != off) {
        return;
    }
    off = !on;
    if (on) {
        coex_enable();
    } else {
        coex_disable();
    }
    printf("[wifi] timed radio sharing with Bluetooth %s\n", on ? "on" : "off");
}

bool wifi_sta_link_up(void)
{
    return wifi_event_status == CYW43_LINK_UP;
}

void wifi_print_status(void)
{
    wifi_state_t state;
    wifi_get_state(&state);
    if (!state.configured) {
        printf("[wifi] no network stored\n");
        return;
    }
    report_log_private("[wifi] the network is \"%s\"", state.ssid);
    printf("[wifi] %s", wifi_status_text(state.link_status));
    if (state.link_status == CYW43_LINK_UP) {
        printf(", %u.%u.%u.%u, %d dBm, channel %u", state.ip[0], state.ip[1], state.ip[2],
               state.ip[3], state.rssi, state.channel);
    }
    printf("%s\n", wifi_paused ? " (paused for setup)" : "");
}
