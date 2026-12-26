/*
 * Wi-Fi on the node. See wifi.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "report_log.h"
#include "wifi.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "lwip/ip4_addr.h"
#include "lwip/netif.h"
#include "node_page.h"
#include "pico/cyw43_arch.h"
#include "storage.h"
#include "tunnel_node.h"
#include "wifi_store.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    WIFI_CHECK_MS = 1000,  // how often the link state is looked at
    WIFI_RETRY_MS = 10000, // wait after a failed join before trying again
    // A join that hasn't finished (joined and got an address) by then is
    // given up and started again: the driver can sit in "joining" for ever,
    // seen after an update restart (0.11.1), and only failures were retried.
    WIFI_JOIN_TIMEOUT_MS = 30000,
    // Looking for the strongest access point usually takes 2 or 3 s.
    WIFI_FIND_TIMEOUT_MS = 8000,
    // Wi-Fi setup from the BOOTSEL button is offered once the stored network
    // hasn't been joined for this long (or there's none).
    WIFI_SETUP_AFTER_MS = 3 * 60 * 1000,
};

// The security mode that last joined the stored network ("Roam WiFi Auth
// Mode"), one byte: tried first, so a restart doesn't spend 10 s or more on
// each wrong mode (an update on trial must reach the service in time).
#define WIFI_MODE_TAG (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'A' << 8) | 'M')

// =============================================================================
// State
// =============================================================================

static bool                   wifi_configured;
static char                   wifi_ssid[WIFI_MAX_SSID + 1];
static int                    wifi_last_status = CYW43_LINK_DOWN;
static uint32_t               wifi_retry_at_ms;
static uint32_t               wifi_join_started_ms;
// Scans can't tell WPA2 from WPA3 (the driver reports both as RSN), so a
// secured network is tried in each mode in turn; the one that works stays.
static const uint32_t WIFI_AUTH_MODES[] = {
    CYW43_AUTH_WPA2_MIXED_PSK,    // WPA2 (and WPA)
    CYW43_AUTH_WPA3_WPA2_AES_PSK, // WPA2/WPA3 transition
    CYW43_AUTH_WPA3_SAE_AES_PSK,  // WPA3 only
};
static const char *const WIFI_AUTH_NAMES[] = {"WPA2", "WPA2/WPA3", "WPA3"};
enum { WIFI_AUTH_COUNT = sizeof WIFI_AUTH_MODES / sizeof WIFI_AUTH_MODES[0] };
static int  wifi_auth_try;   // attempts in this round, from wifi_auth_first
static int  wifi_auth_first; // the mode that last worked (index)
static bool wifi_auth_loaded;
static btstack_timer_source_t wifi_timer;
static bool                   wifi_scanning;
// Before joining, a scan finds the strongest access point of the network: the
// radio joins any of them, given only the name.
static bool                   wifi_finding;
static bool                   wifi_by_name; // the last try with an access point failed: once without
static uint8_t                wifi_ap[6];   // the strongest one found
static int8_t                 wifi_ap_rssi; // 0: none found
static uint8_t                wifi_ap_channel;
static bool                   wifi_paused;  // the setup access point is on (node_page.c)
static uint32_t               wifi_up_ms;   // when the link was last seen up (0: since boot)
static wifi_network_seen_t    wifi_seen[WIFI_SCAN_MAX];
static int                    wifi_seen_count;

// =============================================================================
// Helpers
// =============================================================================

// Index into WIFI_AUTH_MODES of this round's attempt.
static int wifi_auth_index(int attempt)
{
    return (wifi_auth_first + attempt) % WIFI_AUTH_COUNT;
}

static void wifi_mode_load(void)
{
    if (wifi_auth_loaded) {
        return;
    }
    wifi_auth_loaded = true;
    uint8_t mode     = 0;
    if (storage_get(WIFI_MODE_TAG, &mode, 1) == 1 && mode < WIFI_AUTH_COUNT) {
        wifi_auth_first = mode;
    }
}

// Remembers the mode that worked (written only when it changes).
static void wifi_mode_store(int index)
{
    if (index == wifi_auth_first) {
        return;
    }
    wifi_auth_first = index;
    uint8_t mode    = (uint8_t)index;
    storage_set(WIFI_MODE_TAG, &mode, 1);
}

static void wifi_mode_forget(void)
{
    wifi_auth_first  = 0;
    wifi_auth_loaded = true;
    storage_delete(WIFI_MODE_TAG);
}

static const char *wifi_status_text(int status)
{
    switch (status) {
    case CYW43_LINK_DOWN:
        return "not joined";
    case CYW43_LINK_JOIN:
        return "joining";
    case CYW43_LINK_NOIP:
        return "joined, waiting for an address";
    case CYW43_LINK_UP:
        return "connected";
    case CYW43_LINK_FAIL:
        return "join failed";
    case CYW43_LINK_NONET:
        return "network not found";
    case CYW43_LINK_BADAUTH:
        return "wrong password";
    default:
        return "unknown";
    }
}

static int wifi_on_scan_result(void *env, const cyw43_ev_scan_result_t *result);

// Starts joining the stored network, at the access point found if there is
// one. The password is wiped from RAM after.
static void wifi_join_now(void)
{
    wifi_network_t network;
    if (!wifi_store_load(&network)) {
        wifi_configured = false;
        return;
    }
    char ssid[WIFI_MAX_SSID + 1];
    char password[WIFI_MAX_PASSWORD + 1];
    memcpy(ssid, network.ssid, network.ssid_length);
    ssid[network.ssid_length] = '\0';
    memcpy(password, network.password, network.password_length);
    password[network.password_length] = '\0';
    bool     secured = network.password_length > 0;
    wifi_mode_load();
    uint32_t auth    = secured ? WIFI_AUTH_MODES[wifi_auth_index(wifi_auth_try)] : CYW43_AUTH_OPEN;

    memcpy(wifi_ssid, ssid, sizeof ssid);
    wifi_configured = true;
    int result = cyw43_arch_wifi_connect_bssid_async(
        ssid, wifi_ap_rssi != 0 ? wifi_ap : NULL, network.password_length > 0 ? password : NULL, auth);
    memset(password, 0, sizeof password);
    memset(&network, 0, sizeof network);
    wifi_join_started_ms = btstack_run_loop_get_time_ms();
    if (result != 0) {
        printf("[wifi] can't start joining (error %d)\n", result);
    } else {
        report_log_private("[wifi] the stored network is \"%s\"", wifi_ssid);
        printf("[wifi] joining it (%s)",
               secured ? WIFI_AUTH_NAMES[wifi_auth_index(wifi_auth_try)] : "open");
        if (wifi_ap_rssi != 0) {
            printf(", channel %u, %d dBm", wifi_ap_channel, wifi_ap_rssi);
        }
        printf("\n");
    }
}

// Joins the stored network: looks for its strongest access point first, or
// joins at once if a scan can't start or the last access point refused.
static void wifi_join(void)
{
    wifi_network_t network;
    if (!wifi_store_load(&network)) {
        wifi_configured = false;
        return;
    }
    memcpy(wifi_ssid, network.ssid, network.ssid_length);
    wifi_ssid[network.ssid_length] = '\0';
    memset(&network, 0, sizeof network);
    wifi_configured = true;
    if (wifi_auth_try > 0) {
        wifi_join_now(); // the next security mode, at the same access point
        return;
    }
    wifi_ap_rssi    = 0;
    wifi_ap_channel = 0;
    bool find       = !wifi_by_name && !cyw43_wifi_scan_active(&cyw43_state);
    wifi_by_name    = false;
    if (find) {
        cyw43_wifi_scan_options_t options;
        memset(&options, 0, sizeof options);
        wifi_seen_count = 0;
        find            = cyw43_wifi_scan(&cyw43_state, &options, NULL, wifi_on_scan_result) == 0;
    }
    if (!find) {
        wifi_join_now();
        return;
    }
    wifi_finding         = true;
    wifi_join_started_ms = btstack_run_loop_get_time_ms();
}

// Sorts the scan results, strongest first (few entries: insertion sort).
static void wifi_sort_seen(void)
{
    for (int i = 1; i < wifi_seen_count; i++) {
        wifi_network_seen_t item = wifi_seen[i];
        int                 j    = i - 1;
        // Unknown signal (0) sorts last.
        while (j >= 0 && item.rssi != 0 && (wifi_seen[j].rssi == 0 || wifi_seen[j].rssi < item.rssi)) {
            wifi_seen[j + 1] = wifi_seen[j];
            j--;
        }
        wifi_seen[j + 1] = item;
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

// One access point found; keeps the strongest per name. Hidden networks
// (empty names) are skipped.
static int wifi_on_scan_result(void *env, const cyw43_ev_scan_result_t *result)
{
    (void)env;
    if (result == NULL || result->ssid_len == 0 || result->ssid_len > 32) {
        return 0;
    }
    // Some results carry no reading (0 or above): kept as 0, "unknown",
    // and replaced by any real (negative) reading for the same name.
    int8_t rssi = (int8_t)(result->rssi < -128 ? -128 : result->rssi >= 0 ? 0 : result->rssi);
    if (wifi_finding && rssi != 0 && (wifi_ap_rssi == 0 || rssi > wifi_ap_rssi) &&
        strlen(wifi_ssid) == result->ssid_len &&
        memcmp(wifi_ssid, result->ssid, result->ssid_len) == 0) {
        memcpy(wifi_ap, result->bssid, sizeof wifi_ap);
        wifi_ap_rssi    = rssi;
        wifi_ap_channel = (uint8_t)result->channel;
    }
    for (int i = 0; i < wifi_seen_count; i++) {
        if (strlen(wifi_seen[i].ssid) == result->ssid_len &&
            memcmp(wifi_seen[i].ssid, result->ssid, result->ssid_len) == 0) {
            bool known = wifi_seen[i].rssi != 0;
            if (rssi != 0 && (!known || rssi > wifi_seen[i].rssi)) {
                wifi_seen[i].rssi    = rssi;
                wifi_seen[i].channel = (uint8_t)result->channel;
            }
            return 0;
        }
    }
    if (wifi_seen_count < WIFI_SCAN_MAX) {
        wifi_network_seen_t *seen = &wifi_seen[wifi_seen_count++];
        memcpy(seen->ssid, result->ssid, result->ssid_len);
        seen->ssid[result->ssid_len] = '\0';
        seen->rssi                   = rssi;
        seen->channel                = (uint8_t)result->channel;
        seen->secured                = result->auth_mode != 0;
    }
    return 0;
}

static void wifi_on_timer(btstack_timer_source_t *timer)
{
    if (wifi_scanning && !cyw43_wifi_scan_active(&cyw43_state)) {
        wifi_scanning = false;
        wifi_sort_seen();
        printf("[wifi] scan found %d network(s)\n", wifi_seen_count);
        tunnel_node_wifi_scan_done(true);
        node_page_scan_done(true);
        wifi_retry_at_ms = btstack_run_loop_get_time_ms(); // resume joining
    }
    if (wifi_finding &&
        (!cyw43_wifi_scan_active(&cyw43_state) ||
         btstack_run_loop_get_time_ms() - wifi_join_started_ms >= WIFI_FIND_TIMEOUT_MS)) {
        wifi_finding = false;
        wifi_join_now();
    }
    if (wifi_configured && !wifi_scanning && !wifi_paused && !wifi_finding) {
        int status = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
        if (status == CYW43_LINK_UP) {
            wifi_up_ms = btstack_run_loop_get_time_ms();
        }
        if (status != wifi_last_status) {
            wifi_last_status = status;
            uint32_t now     = btstack_run_loop_get_time_ms();
            if (status < 0 && wifi_auth_try + 1 < WIFI_AUTH_COUNT) {
                // Try the next security mode at once; report only the last
                // mode's failure.
                printf("[wifi] %s with %s; trying %s\n", wifi_status_text(status),
                       WIFI_AUTH_NAMES[wifi_auth_index(wifi_auth_try)],
                       WIFI_AUTH_NAMES[wifi_auth_index(wifi_auth_try + 1)]);
                wifi_auth_try++;
                wifi_retry_at_ms = now;
                goto rejoin;
            }
            if (status < 0) {
                wifi_auth_try = 0; // after a pause, start over from the remembered mode
                wifi_by_name  = wifi_ap_rssi != 0;
            }
            if (status == CYW43_LINK_UP) {
                wifi_mode_store(wifi_auth_index(wifi_auth_try));
                wifi_auth_try = 0; // the next join starts with this mode
                // Joining can bring back the driver's default power saving
                // (PM2, up to 200 ms sleeps); latency needs it off.
                cyw43_wifi_pm(&cyw43_state, CYW43_NONE_PM);
                uint32_t pm = 0;
                cyw43_wifi_get_pm(&cyw43_state, &pm);
                // The low nibble is the mode; the rest are timings.
                printf("[wifi] power saving %s (0x%08lx)\n",
                       (pm & 0xf) == CYW43_NO_POWERSAVE_MODE ? "off" : "ON", (unsigned long)pm);
                printf("[wifi] connected as %s\n",
                       ip4addr_ntoa(netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA])));
            } else {
                printf("[wifi] %s\n", wifi_status_text(status));
            }
            tunnel_node_wifi_changed();
            if (status < 0 || status == CYW43_LINK_DOWN) {
                wifi_retry_at_ms = now + WIFI_RETRY_MS;
            }
        }
        bool joining = status == CYW43_LINK_JOIN || status == CYW43_LINK_NOIP;
        if (joining &&
            (int32_t)(btstack_run_loop_get_time_ms() - wifi_join_started_ms) >= WIFI_JOIN_TIMEOUT_MS) {
            printf("[wifi] still %s after %d s; starting again\n",
                   status == CYW43_LINK_JOIN ? "joining" : "waiting for an address",
                   WIFI_JOIN_TIMEOUT_MS / 1000);
            cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
            wifi_by_name = wifi_ap_rssi != 0;
            wifi_join(); // restarts the clock
        }
    rejoin:;
        bool failed = status < 0 || status == CYW43_LINK_DOWN;
        if (failed && (int32_t)(btstack_run_loop_get_time_ms() - wifi_retry_at_ms) >= 0) {
            wifi_join();
            wifi_retry_at_ms = btstack_run_loop_get_time_ms() + WIFI_RETRY_MS;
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
    cyw43_arch_enable_sta_mode();
    // Power saving adds tens of ms of latency (gui-plan §5.6: off).
    cyw43_wifi_pm(&cyw43_state, CYW43_NONE_PM);
    wifi_join();

    btstack_run_loop_set_timer_handler(&wifi_timer, &wifi_on_timer);
    btstack_run_loop_set_timer(&wifi_timer, WIFI_CHECK_MS);
    btstack_run_loop_add_timer(&wifi_timer);
}

bool wifi_set(const char *ssid, const char *password)
{
    if (!wifi_store_save(ssid, password)) {
        return false;
    }
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_auth_try    = 0;
    wifi_finding     = false;
    wifi_by_name     = false;
    wifi_mode_forget(); // a new network: start from WPA2 again
    wifi_join();
    tunnel_node_wifi_changed();
    return true;
}

// Troubleshooting (console): store a remembered mode, and leave and rejoin.
bool wifi_debug_set_mode(int index)
{
    if (index < 0 || index >= WIFI_AUTH_COUNT) {
        return false;
    }
    wifi_mode_load();
    wifi_auth_first = index;
    uint8_t mode    = (uint8_t)index;
    return storage_set(WIFI_MODE_TAG, &mode, 1);
}

void wifi_debug_rejoin(void)
{
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_auth_try    = 0;
    wifi_join();
}

void wifi_forget(void)
{
    wifi_store_forget();
    wifi_mode_forget();
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_configured  = false;
    wifi_finding     = false;
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_ssid[0]     = '\0';
    tunnel_node_wifi_changed();
}

bool wifi_scan_start(void)
{
    if (wifi_scanning) {
        return true; // already running; its results will come
    }
    if (wifi_finding && cyw43_wifi_scan_active(&cyw43_state)) {
        wifi_finding  = false; // the same scan; joining starts again after it
        wifi_scanning = true;
        return true;
    }
    // A join that keeps failing would hold the radio; scanning needs it.
    if (cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA) != CYW43_LINK_UP) {
        cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    }
    cyw43_wifi_scan_options_t options;
    memset(&options, 0, sizeof options);
    wifi_seen_count = 0;
    int result      = cyw43_wifi_scan(&cyw43_state, &options, NULL, wifi_on_scan_result);
    if (result != 0) {
        printf("[wifi] can't start a scan (error %d)\n", result);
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
        wifi_finding = false;
        cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
        printf("[wifi] paused for Wi-Fi setup\n");
    } else {
        wifi_auth_try    = 0;
        wifi_retry_at_ms = btstack_run_loop_get_time_ms(); // the timer rejoins
        printf("[wifi] resumed\n");
    }
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_up_ms       = btstack_run_loop_get_time_ms(); // a fresh wait before setup again
}

const char *wifi_setup_refused(void)
{
    if (!wifi_configured) {
        return NULL;
    }
    if (cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA) == CYW43_LINK_UP) {
        return "Wi-Fi is connected; change it from the Blueteeth window";
    }
    uint32_t down_ms = btstack_run_loop_get_time_ms() - wifi_up_ms;
    if (down_ms < WIFI_SETUP_AFTER_MS) {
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
    int status         = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
    state->link_status = (int8_t)(wifi_finding ? CYW43_LINK_JOIN : status);
    memcpy(state->ssid, wifi_ssid, sizeof state->ssid);
    if (status == CYW43_LINK_UP) {
        state->channel = wifi_ap_channel;
        int32_t rssi = 0;
        cyw43_wifi_get_rssi(&cyw43_state, &rssi);
        state->rssi = (int8_t)(rssi < -128 ? -128 : rssi > 0 ? 0 : rssi);
        const ip4_addr_t *ip = netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA]);
        memcpy(state->ip, &ip->addr, 4); // network order: a.b.c.d
    }
}

bool wifi_ap_start(const char *ssid, const char *password)
{
    cyw43_arch_enable_ap_mode(ssid, password, CYW43_AUTH_WPA2_AES_PSK);
    return true;
}

void wifi_ap_stop(void)
{
    cyw43_arch_disable_ap_mode();
    // Removing the access point's interface left lwIP without a default.
    netif_set_default(&cyw43_state.netif[CYW43_ITF_STA]);
}

struct netif *wifi_ap_netif(void)
{
    return &cyw43_state.netif[CYW43_ITF_AP];
}

bool wifi_sta_link_up(void)
{
    return cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA) == CYW43_LINK_UP;
}

void wifi_print_status(void)
{
    if (!wifi_configured) {
        printf("wifi: no network stored (wifi join <name>)\n");
        return;
    }
    int status = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
    report_log_private("wifi: the network is \"%s\"", wifi_ssid);
    printf("wifi: %s", wifi_status_text(status));
    if (status == CYW43_LINK_UP) {
        int32_t rssi = 0;
        cyw43_wifi_get_rssi(&cyw43_state, &rssi);
        printf(", %s, %ld dBm", ip4addr_ntoa(netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA])),
               (long)rssi);
    }
    printf("\n");
}
