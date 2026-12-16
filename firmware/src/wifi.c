/*
 * Wi-Fi on the node. See wifi.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "wifi.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "btstack_tlv.h"
#include "lwip/ip4_addr.h"
#include "lwip/netif.h"
#include "pico/cyw43_arch.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    WIFI_MAX_SSID     = 32,
    WIFI_MAX_PASSWORD = 63,
    WIFI_CHECK_MS     = 1000,  // how often the link state is looked at
    WIFI_RETRY_MS     = 10000, // wait after a failed join before trying again
};

// Our TLV tag for the stored network ("Roamba WiFi").
#define WIFI_TAG (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'I' << 8) | 'F')

// =============================================================================
// Types
// =============================================================================

// As stored in flash: lengths first, then text without terminators.
typedef struct {
    uint8_t ssid_length;
    uint8_t password_length;
    char    ssid[WIFI_MAX_SSID];
    char    password[WIFI_MAX_PASSWORD];
} wifi_network_t;

// =============================================================================
// State
// =============================================================================

static bool                   wifi_configured;
static char                   wifi_ssid[WIFI_MAX_SSID + 1];
static int                    wifi_last_status = CYW43_LINK_DOWN;
static uint32_t               wifi_retry_at_ms;
static btstack_timer_source_t wifi_timer;

// =============================================================================
// Helpers
// =============================================================================

static bool wifi_load(wifi_network_t *network)
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv == NULL) {
        return false;
    }
    int size = tlv->get_tag(context, WIFI_TAG, (uint8_t *)network, sizeof *network);
    return size == (int)sizeof *network && network->ssid_length > 0 &&
           network->ssid_length <= WIFI_MAX_SSID && network->password_length <= WIFI_MAX_PASSWORD;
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

// Starts joining the stored network. The password is wiped from RAM after.
static void wifi_join(void)
{
    wifi_network_t network;
    if (!wifi_load(&network)) {
        wifi_configured = false;
        return;
    }
    char ssid[WIFI_MAX_SSID + 1];
    char password[WIFI_MAX_PASSWORD + 1];
    memcpy(ssid, network.ssid, network.ssid_length);
    ssid[network.ssid_length] = '\0';
    memcpy(password, network.password, network.password_length);
    password[network.password_length] = '\0';
    uint32_t auth = network.password_length > 0 ? CYW43_AUTH_WPA2_MIXED_PSK : CYW43_AUTH_OPEN;

    memcpy(wifi_ssid, ssid, sizeof ssid);
    wifi_configured = true;
    int result      = cyw43_arch_wifi_connect_async(ssid, network.password_length > 0 ? password : NULL, auth);
    memset(password, 0, sizeof password);
    memset(&network, 0, sizeof network);
    if (result != 0) {
        printf("[wifi] can't start joining \"%s\" (error %d)\n", wifi_ssid, result);
    } else {
        printf("[wifi] joining \"%s\"\n", wifi_ssid);
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void wifi_on_timer(btstack_timer_source_t *timer)
{
    if (wifi_configured) {
        int status = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
        if (status != wifi_last_status) {
            wifi_last_status = status;
            if (status == CYW43_LINK_UP) {
                printf("[wifi] connected to \"%s\" as %s\n", wifi_ssid,
                       ip4addr_ntoa(netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA])));
            } else {
                printf("[wifi] %s\n", wifi_status_text(status));
            }
            tunnel_node_wifi_changed();
            if (status < 0 || status == CYW43_LINK_DOWN) {
                wifi_retry_at_ms = btstack_run_loop_get_time_ms() + WIFI_RETRY_MS;
            }
        }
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
    cyw43_wifi_pm(&cyw43_state, CYW43_NO_POWERSAVE_MODE);
    wifi_join();

    btstack_run_loop_set_timer_handler(&wifi_timer, &wifi_on_timer);
    btstack_run_loop_set_timer(&wifi_timer, WIFI_CHECK_MS);
    btstack_run_loop_add_timer(&wifi_timer);
}

bool wifi_set(const char *ssid, const char *password)
{
    size_t ssid_length     = strlen(ssid);
    size_t password_length = strlen(password);
    if (ssid_length == 0 || ssid_length > WIFI_MAX_SSID || password_length > WIFI_MAX_PASSWORD ||
        (password_length > 0 && password_length < 8)) {
        return false;
    }
    wifi_network_t network;
    memset(&network, 0, sizeof network);
    network.ssid_length     = (uint8_t)ssid_length;
    network.password_length = (uint8_t)password_length;
    memcpy(network.ssid, ssid, ssid_length);
    memcpy(network.password, password, password_length);

    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    bool stored = tlv != NULL &&
                  tlv->store_tag(context, WIFI_TAG, (const uint8_t *)&network, sizeof network) == 0;
    memset(&network, 0, sizeof network);
    if (!stored) {
        return false;
    }
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_join();
    tunnel_node_wifi_changed();
    return true;
}

void wifi_forget(void)
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv != NULL) {
        tlv->delete_tag(context, WIFI_TAG);
    }
    cyw43_wifi_leave(&cyw43_state, CYW43_ITF_STA);
    wifi_configured  = false;
    wifi_last_status = CYW43_LINK_DOWN;
    wifi_ssid[0]     = '\0';
    tunnel_node_wifi_changed();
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
    state->link_status = (int8_t)status;
    memcpy(state->ssid, wifi_ssid, sizeof state->ssid);
    if (status == CYW43_LINK_UP) {
        int32_t rssi = 0;
        cyw43_wifi_get_rssi(&cyw43_state, &rssi);
        state->rssi = (int8_t)(rssi < -128 ? -128 : rssi > 0 ? 0 : rssi);
        const ip4_addr_t *ip = netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA]);
        memcpy(state->ip, &ip->addr, 4); // network order: a.b.c.d
    }
}

void wifi_print_status(void)
{
    if (!wifi_configured) {
        printf("wifi: no network stored (wifi join <name>)\n");
        return;
    }
    int status = cyw43_tcpip_link_status(&cyw43_state, CYW43_ITF_STA);
    printf("wifi: \"%s\", %s", wifi_ssid, wifi_status_text(status));
    if (status == CYW43_LINK_UP) {
        int32_t rssi = 0;
        cyw43_wifi_get_rssi(&cyw43_state, &rssi);
        printf(", %s, %ld dBm", ip4addr_ntoa(netif_ip4_addr(&cyw43_state.netif[CYW43_ITF_STA])),
               (long)rssi);
    }
    printf("\n");
}
