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
#include "net_link.h"
#include "node_page.h"
#include "pico/cyw43_arch.h"
#include "storage.h"
#include "tunnel_node.h"
#include "usb_link.h"
#include "wifi_change.h"
#include "wifi_store.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    WIFI_CHECK_MS = 1000,  // how often the link state is looked at
    WIFI_START_MS = 100,   // the same, until it's first up
    WIFI_RETRY_MS = 10000, // wait after a failed join before trying again
    // The first tries, from start-up or a lost link, go faster: a radio that
    // has just started often fails one, and another access point may do.
    WIFI_QUICK_TRIES      = 6,
    WIFI_QUICK_RETRY_MS   = 500,
    WIFI_QUICK_JOIN_MS    = 3000, // a join that works takes 1 or 2 s
    WIFI_QUICK_ADDRESS_MS = 5000,
    // The access point and security mode that last worked are tried this often
    // before others: an access point that still counts the node as joined, from
    // before a power cut, refuses it at first (802.11w's SA query).
    WIFI_KEPT_TRIES = 3,
    WIFI_GOODBYE_MS = 100, // for the radio to send that it leaves
    WIFI_LEAVE_MS   = 300, // for the driver's word that it has left
    // An access point weaker than this isn't kept for the next start.
    WIFI_KEEP_DBM = -70,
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

// The access point that last worked ("Roam WiFi Point"), and its channel: the
// first one tried, without looking for others.
#define WIFI_POINT_TAG (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'P' << 8) | 'T')
enum { WIFI_STATUS_NEW = 100 }; // none of the driver's: the next one is news
enum { WIFI_BSSID_SIZE = 6, WIFI_POINT_SIZE = WIFI_BSSID_SIZE + 1 };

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
static bool                   wifi_auth_known; // wifi_auth_first has worked, or was stored
static btstack_timer_source_t wifi_timer;
static bool                   wifi_scanning;
// Before joining, a scan finds the strongest access point of the network: the
// radio joins any of them, given only the name.
static bool                   wifi_finding;
static bool                   wifi_by_name; // the last try with an access point failed: once without
static bool                   wifi_ap_set;  // join this one:
static uint8_t                wifi_ap[WIFI_BSSID_SIZE]; // the strongest one found, or the kept one
static int8_t                 wifi_ap_rssi;             // 0: unknown
static int                    wifi_point_tries;         // the kept one, since Wi-Fi was last up
static bool                   wifi_avoid_set;           // one that gave no address:
static uint8_t                wifi_avoid[WIFI_BSSID_SIZE];
static uint8_t                wifi_avoid_channel;
static int                    wifi_tries;   // failed since Wi-Fi was last up
static bool                   wifi_leaving; // join again once it has left
static uint32_t               wifi_left_ms;
static uint8_t                wifi_ap_channel;
static bool                   wifi_paused;  // the setup access point is on (node_page.c)
static uint32_t               wifi_up_ms;   // when the link was last seen up (0: since boot)
static wifi_network_seen_t    wifi_seen[WIFI_SCAN_MAX];
static int                    wifi_seen_count;
// Joining since start-up, for the service's log: no names.
static char wifi_steps[180];
static bool wifi_was_up;
static bool wifi_steps_told;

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
        wifi_auth_known = true;
    }
}

// Remembers the mode that worked (written only when it changes).
static void wifi_mode_store(int index)
{
    if (index == wifi_auth_first) {
        return;
    }
    wifi_auth_first = index;
    if (wifi_change_trying()) {
        return; // stored if the network is kept
    }
    uint8_t mode = (uint8_t)index;
    storage_set(WIFI_MODE_TAG, &mode, 1);
}

static void wifi_mode_forget(void)
{
    wifi_auth_first  = 0;
    wifi_auth_loaded = true;
    wifi_auth_known  = false;
    storage_delete(WIFI_MODE_TAG);
}

// Adds a step to the start report, until Wi-Fi is first up. One that doesn't
// fit is cut off.
static void wifi_note_step(const char *what)
{
    if (wifi_was_up) {
        return;
    }
    size_t   used = strlen(wifi_steps);
    uint32_t now  = btstack_run_loop_get_time_ms();
    snprintf(&wifi_steps[used], sizeof wifi_steps - used, "%s%lu.%lu s %s", used > 0 ? ", " : "",
             (unsigned long)(now / 1000), (unsigned long)(now % 1000 / 100), what);
}

static void wifi_point_forget(void)
{
    uint8_t kept[WIFI_POINT_SIZE];
    if (storage_get(WIFI_POINT_TAG, kept, sizeof kept) > 0) {
        storage_delete(WIFI_POINT_TAG);
    }
}

// Takes the kept access point, once until Wi-Fi is up again.
static bool wifi_point_take(void)
{
    uint8_t kept[WIFI_POINT_SIZE];
    if (wifi_change_trying() || wifi_point_tries >= WIFI_KEPT_TRIES ||
        storage_get(WIFI_POINT_TAG, kept, sizeof kept) != WIFI_POINT_SIZE ||
        (wifi_avoid_set && memcmp(kept, wifi_avoid, sizeof wifi_avoid) == 0)) {
        return false;
    }
    wifi_point_tries++;
    memcpy(wifi_ap, kept, WIFI_BSSID_SIZE);
    wifi_ap_channel = kept[WIFI_BSSID_SIZE];
    wifi_ap_rssi    = 0;
    wifi_ap_set     = true;
    return true;
}

// Wi-Fi is up: keeps the access point for the next start if it's a good one.
// Written only when it changes.
static void wifi_point_keep(void)
{
    uint8_t now[WIFI_POINT_SIZE];
    uint8_t kept[WIFI_POINT_SIZE];
    int32_t rssi = 0;
    if (wifi_change_trying() || !wifi_ap_set || cyw43_wifi_get_rssi(&cyw43_state, &rssi) != 0) {
        return; // joined by name: which one isn't known
    }
    if (rssi < WIFI_KEEP_DBM) {
        wifi_point_forget(); // look for a better one next time
        return;
    }
    memcpy(now, wifi_ap, WIFI_BSSID_SIZE);
    now[WIFI_BSSID_SIZE] = wifi_ap_channel;
    if (storage_get(WIFI_POINT_TAG, kept, sizeof kept) != WIFI_POINT_SIZE ||
        memcmp(now, kept, sizeof now) != 0) {
        storage_set(WIFI_POINT_TAG, now, sizeof now);
    }
}

static uint32_t wifi_retry_wait(void)
{
    return wifi_tries < WIFI_QUICK_TRIES ? WIFI_QUICK_RETRY_MS : WIFI_RETRY_MS;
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
    if (!wifi_change_network(&network)) {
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
    int result      = cyw43_wifi_join(&cyw43_state, network.ssid_length, (const uint8_t *)ssid,
                                      network.password_length, (const uint8_t *)password, auth,
                                      wifi_ap_set ? wifi_ap : NULL,
                                      wifi_ap_set ? wifi_ap_channel : CYW43_CHANNEL_NONE);
    memset(password, 0, sizeof password);
    memset(&network, 0, sizeof network);
    wifi_join_started_ms = btstack_run_loop_get_time_ms();
    if (result != 0) {
        printf("[wifi] can't start joining (error %d)\n", result);
    } else {
        // So a failure as the last one is seen, however fast it comes.
        wifi_last_status = WIFI_STATUS_NEW;
        report_log_private("[wifi] the stored network is \"%s\"", wifi_ssid);
        printf("[wifi] joining it (%s)",
               secured ? WIFI_AUTH_NAMES[wifi_auth_index(wifi_auth_try)] : "open");
        if (wifi_ap_set) {
            printf(", channel %u, %d dBm", wifi_ap_channel, wifi_ap_rssi);
        }
        printf("\n");
        char step[40];
        snprintf(step, sizeof step, "%s ch %u %d dBm",
                 secured ? WIFI_AUTH_NAMES[wifi_auth_index(wifi_auth_try)] : "open",
                 wifi_ap_set ? wifi_ap_channel : 0, wifi_ap_set ? wifi_ap_rssi : 0);
        wifi_note_step(step);
    }
}

// Joins the stored network: looks for its strongest access point first, or
// joins at once if a scan can't start or the last access point refused.
static void wifi_join(void)
{
    wifi_network_t network;
    if (!wifi_change_network(&network)) {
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
    if (wifi_point_take()) {
        wifi_join_now();
        return;
    }
    wifi_ap_set     = false;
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

// Leaves, and joins wifi_change_network() from scratch once the radio has
// left. What is remembered of the stored network isn't used for one on trial.
static void wifi_start_over(void)
{
    net_link_restart("changing the Wi-Fi network");
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    // The old network's address would read as "connected" on the new one.
    netif_set_ipaddr(&cyw43_state.netif[CYW43_ITF_STA], IP4_ADDR_ANY4);
    wifi_auth_first  = 0;
    wifi_auth_known  = false;
    wifi_auth_loaded = wifi_change_trying();
    wifi_auth_try    = 0;
    wifi_tries       = 0;
    wifi_point_tries = 0;
    wifi_finding     = false;
    wifi_by_name     = false;
    wifi_ap_set      = false;
    wifi_avoid_set   = false;
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_configured  = true; // until the join finds none
    wifi_leaving     = true;
    wifi_left_ms     = btstack_run_loop_get_time_ms();
}

// A change of network asked for from the window (wifi_change.h).
static void wifi_look_at_change(void)
{
    int status = wifi_leaving || wifi_finding ? CYW43_LINK_JOIN
                                              : cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
    switch (wifi_change_next(btstack_run_loop_get_time_ms(), status,
                             usb_link_service_present() || !net_link_configured())) {
    case WIFI_CHANGE_NOTHING:
        return;
    case WIFI_CHANGE_JOIN:
        wifi_mode_forget();
        wifi_point_forget();
        wifi_start_over();
        break;
    case WIFI_CHANGE_TRY:
    case WIFI_CHANGE_GO_BACK:
        wifi_start_over();
        break;
    case WIFI_CHANGE_KEEP: {
        uint8_t mode = (uint8_t)wifi_auth_first;
        storage_set(WIFI_MODE_TAG, &mode, 1);
        wifi_point_forget(); // the old network's
        wifi_point_keep();
        break;
    }
    }
    tunnel_node_send_wifi_change();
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
        memcmp(wifi_ssid, result->ssid, result->ssid_len) == 0 &&
        !(wifi_avoid_set && memcmp(wifi_avoid, result->bssid, sizeof wifi_avoid) == 0)) {
        memcpy(wifi_ap, result->bssid, sizeof wifi_ap);
        wifi_ap_set     = true;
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
    if (!wifi_scanning && !wifi_paused) {
        wifi_look_at_change();
    }
    if (wifi_finding &&
        (!cyw43_wifi_scan_active(&cyw43_state) ||
         btstack_run_loop_get_time_ms() - wifi_join_started_ms >= WIFI_FIND_TIMEOUT_MS)) {
        wifi_finding = false;
        if (wifi_avoid_set && (!wifi_ap_set || wifi_ap_rssi < WIFI_KEEP_DBM)) {
            // No good other one: better the one that gave no address again.
            memcpy(wifi_ap, wifi_avoid, sizeof wifi_ap);
            wifi_ap_channel = wifi_avoid_channel;
            wifi_ap_rssi    = 0;
            wifi_ap_set     = true;
        }
        wifi_avoid_set = false;
        wifi_join_now();
    }
    if (wifi_configured && !wifi_scanning && !wifi_paused && !wifi_finding) {
        int status = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
        if (wifi_leaving) {
            // Not before: its "disconnected" would end the new join too.
            if (btstack_run_loop_get_time_ms() - wifi_left_ms >= WIFI_LEAVE_MS) {
                wifi_leaving     = false;
                wifi_last_status = CYW43_LINK_DOWN;
                wifi_join();
                if (!wifi_configured) { // back to none
                    wifi_ssid[0] = '\0';
                    tunnel_node_wifi_changed();
                }
            }
            goto done;
        }
        if (status == CYW43_LINK_UP) {
            wifi_up_ms = btstack_run_loop_get_time_ms();
        }
        if (status != wifi_last_status) {
            wifi_last_status = status;
            wifi_note_step(wifi_status_text(status));
            wifi_was_up      = wifi_was_up || status == CYW43_LINK_UP;
            uint32_t now     = btstack_run_loop_get_time_ms();
            if (status == CYW43_LINK_NOIP) {
                wifi_join_started_ms = now; // the address has its own time
            }
            // The radio can also say "not found" of one with another
            // security mode. Only with a mode that has worked does it mean
            // that the access point isn't heard.
            bool other_mode = wifi_auth_known
                ? status != CYW43_LINK_NONET && wifi_tries >= WIFI_KEPT_TRIES
                : true;
            if (status < 0 && other_mode && wifi_auth_try + 1 < WIFI_AUTH_COUNT) {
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
                wifi_by_name =
                    wifi_ap_set && wifi_ap_rssi != 0; // not after the kept one: look first
                wifi_tries++;
            }
            if (status == CYW43_LINK_UP) {
                wifi_mode_store(wifi_auth_index(wifi_auth_try));
                wifi_auth_try = 0; // the next join starts with this mode
                wifi_point_keep();
                wifi_point_tries = 0;
                wifi_avoid_set   = false;
                wifi_tries       = 0;
                wifi_auth_known  = true;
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
                wifi_retry_at_ms = now + wifi_retry_wait();
            }
        }
        bool joining = status == CYW43_LINK_JOIN || status == CYW43_LINK_NOIP;
        uint32_t timeout = wifi_tries >= WIFI_QUICK_TRIES ? WIFI_JOIN_TIMEOUT_MS
                           : status == CYW43_LINK_NOIP    ? WIFI_QUICK_ADDRESS_MS
                                                          : WIFI_QUICK_JOIN_MS;
        if (joining && btstack_run_loop_get_time_ms() - wifi_join_started_ms >= timeout) {
            printf("[wifi] still %s after %d s; starting again\n",
                   status == CYW43_LINK_JOIN ? "joining" : "waiting for an address",
                   (int)(timeout / 1000));
            if (status == CYW43_LINK_NOIP && wifi_ap_set) {
                memcpy(wifi_avoid, wifi_ap, sizeof wifi_avoid);
                wifi_avoid_channel = wifi_ap_channel;
                wifi_avoid_set     = true; // it gives no address: another one next
            }
            wifi_tries++;
            // A join that hangs may be the mode's fault, until one has worked.
            bool next_mode = status == CYW43_LINK_JOIN && !wifi_auth_known;
            wifi_auth_try  = next_mode ? (wifi_auth_try + 1) % WIFI_AUTH_COUNT : 0;
            wifi_leaving   = true;
            wifi_left_ms  = btstack_run_loop_get_time_ms();
            cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
            goto done;
        }
    rejoin:;
        bool failed = status < 0 || status == CYW43_LINK_DOWN;
        if (failed && (int32_t)(btstack_run_loop_get_time_ms() - wifi_retry_at_ms) >= 0) {
            wifi_join();
            wifi_retry_at_ms = btstack_run_loop_get_time_ms() + wifi_retry_wait();
        }
    }
done:
    btstack_run_loop_set_timer(timer, wifi_was_up ? WIFI_CHECK_MS : WIFI_START_MS);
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
    wifi_change_init();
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
    wifi_change_cancel();
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_auth_try    = 0;
    wifi_finding     = false;
    wifi_by_name     = false;
    wifi_mode_forget(); // a new network: start from WPA2 again
    wifi_point_forget();
    wifi_avoid_set = false;
    wifi_leaving   = false;
    wifi_tries     = 0;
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
    wifi_change_cancel();
    wifi_store_forget();
    wifi_mode_forget();
    wifi_point_forget();
    wifi_leaving = false;
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_configured  = false;
    wifi_finding     = false;
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_ssid[0]     = '\0';
    tunnel_node_wifi_changed();
}

void wifi_leave_for_restart(void)
{
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    sleep_ms(WIFI_GOODBYE_MS);
}

bool wifi_take_start_report(char *text, size_t size)
{
    if (!wifi_was_up || wifi_steps_told) {
        return false;
    }
    wifi_steps_told = true;
    snprintf(text, size, "Wi-Fi start: %s", wifi_steps);
    return true;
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
