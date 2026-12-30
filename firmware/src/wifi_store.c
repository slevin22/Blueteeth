/*
 * The stored Wi-Fi network. See wifi_store.h.
 */

#include "wifi_store.h"

#include <string.h>

#include "storage.h"

// "Roam WiFi".
#define WIFI_TAG (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'I' << 8) | 'F')

bool wifi_store_valid(const wifi_network_t *network)
{
    return network->ssid_length > 0 && network->ssid_length <= WIFI_MAX_SSID &&
           network->password_length <= WIFI_MAX_PASSWORD &&
           (network->password_length == 0 || network->password_length >= WIFI_MIN_PASSWORD);
}

bool wifi_store_load(wifi_network_t *network)
{
    return storage_get(WIFI_TAG, network, sizeof *network) == (int)sizeof *network &&
           wifi_store_valid(network);
}

bool wifi_store_put(const wifi_network_t *network)
{
    return wifi_store_valid(network) && storage_set(WIFI_TAG, network, sizeof *network);
}

bool wifi_store_save(const char *ssid, const char *password)
{
    size_t ssid_length     = strlen(ssid);
    size_t password_length = strlen(password);
    if (ssid_length == 0 || ssid_length > WIFI_MAX_SSID || password_length > WIFI_MAX_PASSWORD ||
        (password_length > 0 && password_length < WIFI_MIN_PASSWORD)) {
        return false;
    }
    wifi_network_t network;
    memset(&network, 0, sizeof network);
    network.ssid_length     = (uint8_t)ssid_length;
    network.password_length = (uint8_t)password_length;
    memcpy(network.ssid, ssid, ssid_length);
    memcpy(network.password, password, password_length);
    bool stored = storage_set(WIFI_TAG, &network, sizeof network);
    memset(&network, 0, sizeof network);
    return stored;
}

void wifi_store_forget(void)
{
    storage_delete(WIFI_TAG);
}
