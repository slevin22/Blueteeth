/*
 * The Wi-Fi network a node joins, in flash: the same record on every board
 * (wifi.c, esp32/main/wifi_esp32.c).
 */

#ifndef BLUETEETH_WIFI_STORE_H
#define BLUETEETH_WIFI_STORE_H

#include <stdbool.h>
#include <stdint.h>

enum {
    WIFI_MAX_SSID     = 32,
    WIFI_MIN_PASSWORD = 8, // or none: an open network
    WIFI_MAX_PASSWORD = 63,
};

// As stored: lengths first, then text without terminators.
typedef struct {
    uint8_t ssid_length;
    uint8_t password_length;
    char    ssid[WIFI_MAX_SSID];
    char    password[WIFI_MAX_PASSWORD];
} wifi_network_t;

// False if no network is stored, or its record doesn't make sense.
bool wifi_store_load(wifi_network_t *network);

// False if the name or password has a length no network has, or flash refused.
bool wifi_store_save(const char *ssid, const char *password);

// Whether the lengths are ones a network can have.
bool wifi_store_valid(const wifi_network_t *network);

// Stores one that is valid. False if it isn't, or flash refused.
bool wifi_store_put(const wifi_network_t *network);

void wifi_store_forget(void);

#endif
