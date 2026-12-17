// ESP32 stand-in for the Pico SDK's pico/cyw43_arch.h: only what the shared
// sources use. There is no CYW43; Wi-Fi is esp_wifi (main/wifi_esp32.c).
#ifndef BLUETEETH_ESP32_CYW43_ARCH_H
#define BLUETEETH_ESP32_CYW43_ARCH_H

#include <stdint.h>

// wifi_state_t.link_status (protocol/tunnel.md §8), the CYW43's values.
#define CYW43_LINK_DOWN    0
#define CYW43_LINK_JOIN    1
#define CYW43_LINK_NOIP    2
#define CYW43_LINK_UP      3
#define CYW43_LINK_FAIL    (-1)
#define CYW43_LINK_NONET   (-2)
#define CYW43_LINK_BADAUTH (-3)

// lwIP's lock: the BTstack run loop already holds it whenever node code
// runs (main/big_lock.c), and lwIP's callbacks run under it too.
static inline void cyw43_arch_lwip_begin(void) {}
static inline void cyw43_arch_lwip_end(void) {}

// The Wi-Fi MAC minus one, so identity.c's "Wi-Fi MAC + 1" factory address
// comes out as the ESP32's own Bluetooth address (base MAC + 2).
void cyw43_hal_get_mac(int interface, uint8_t mac[6]);

#endif
