/*
 * Small Pico SDK calls the shared sources make (include/pico, include/hardware),
 * on the ESP32.
 */

#include <stdio.h>
#include <string.h>

#include "esp_mac.h"
#include "esp_system.h"
#include "hardware/watchdog.h"
#include "nvs_flash.h"
#include "pico/cyw43_arch.h"
#include "pico/unique_id.h"
#include "storage.h"

void pico_get_unique_board_id(pico_unique_board_id_t *id)
{
    uint8_t mac[6] = {0};
    esp_efuse_mac_get_default(mac); // the factory MAC, whatever the node uses
    id->id[0] = 0xE5;
    id->id[1] = 0x32;
    memcpy(&id->id[2], mac, sizeof mac);
}

void pico_get_unique_board_id_string(char *out, unsigned length)
{
    pico_unique_board_id_t id;
    pico_get_unique_board_id(&id);
    static const char hex[] = "0123456789ABCDEF";
    unsigned          at    = 0;
    for (int i = 0; i < PICO_UNIQUE_BOARD_ID_SIZE_BYTES && at + 2 < length; i++) {
        out[at++] = hex[id.id[i] >> 4];
        out[at++] = hex[id.id[i] & 0x0F];
    }
    if (length > 0) {
        out[at < length ? at : length - 1] = '\0';
    }
}

// The whole NVS partition: BTstack's store, and what ESP-IDF keeps there.
bool storage_erase_all_and_restart(void)
{
    nvs_flash_deinit(); // else the erase is refused
    if (nvs_flash_erase() != ESP_OK) {
        return false;
    }
    esp_restart(); // at once: nothing may write again
}

void cyw43_hal_get_mac(int interface, uint8_t mac[6])
{
    (void)interface;
    // identity.c adds 1 for the Bluetooth address; the ESP32's own is the
    // base MAC + 2, so hand it the base + 1.
    uint8_t base[6] = {0};
    esp_efuse_mac_get_default(base);
    memcpy(mac, base, 6);
    for (int i = 5; i >= 0; i--) {
        if (++mac[i] != 0) {
            break;
        }
    }
}

void watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t delay_ms)
{
    (void)pc;
    (void)sp;
    (void)delay_ms;
    fflush(stdout);
    esp_restart();
}

void watchdog_update(void)
{
}

// BTstack's storage is NVS here; its flash-bank error counts (tunnel_node.c's
// storage report) are always zero.
void flash_bank_report(int *failures, int *last_error);
void flash_bank_report(int *failures, int *last_error)
{
    *failures   = 0;
    *last_error = 0;
}
