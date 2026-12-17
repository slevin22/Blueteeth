/*
 * The ESP32's Bluetooth transmit power, from the node setting (protocol
 * §13 key 0x03; node_settings_tx_power()): -12 to +9 dBm in 3 dB steps,
 * +3 dBm (ESP-IDF's default) until changed. LE takes a change at once;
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
    // LE: the connection slots keep their own value once set, so set them
    // all (one not in use may refuse: it then takes the default), then
    // advertising, scanning and the default.
    for (int type = ESP_BLE_PWR_TYPE_CONN_HDL0; type <= ESP_BLE_PWR_TYPE_CONN_HDL8; type++) {
        esp_ble_tx_power_set((esp_ble_power_type_t)type, level);
    }
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, level) == ESP_OK && ok;
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_SCAN, level) == ESP_OK && ok;
    ok = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_DEFAULT, level) == ESP_OK && ok;
    if (starting) {
        ok = esp_bredr_tx_power_set(level, level) == ESP_OK && ok;
    }
    printf("[radio] transmit power %d dBm%s%s\n", dbm,
           starting ? "" : " (LE now, Classic after a restart)", ok ? "" : " (not all taken)");
}
