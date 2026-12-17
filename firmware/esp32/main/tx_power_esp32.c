/*
 * The ESP32's Bluetooth transmit power, from the node setting (protocol
 * §13 key 0x03; node_settings_tx_power()): -12 to +9 dBm in 3 dB steps,
 * +3 dBm (ESP-IDF's default) until changed. New LE connections take a change;
 * Classic only before the radio first transmits, so at the next start.
 */

#include <stdbool.h>
#include <stdio.h>

#include "esp_bt.h"

#include "node_settings.h"
#include "radio.h"
#include "tx_power_step.h"

void radio_tx_power_apply(bool starting)
{
    int8_t            dbm   = node_settings_tx_power();
    esp_power_level_t level = (esp_power_level_t)tx_power_level(dbm);
    bool              ok    = true;
    // LE: advertising, scanning and the default, which connections take.
    // Not the connection slots: ESP-IDF allows setting one only while it's
    // in use.
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, level) == ESP_OK && ok;
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_SCAN, level) == ESP_OK && ok;
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_DEFAULT, level) == ESP_OK && ok;
    if (starting) {
        ok = esp_bredr_tx_power_set(level, level) == ESP_OK && ok;
    }
    printf("[radio] transmit power %d dBm%s%s\n", dbm,
           starting ? "" : " (new LE connections; Classic after a restart)", ok ? "" : " (not all taken)");
}
