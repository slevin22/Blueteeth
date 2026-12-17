// ESP32 stand-in for the Pico SDK's hardware/watchdog.h.
#ifndef BLUETEETH_ESP32_WATCHDOG_H
#define BLUETEETH_ESP32_WATCHDOG_H

#include <stdint.h>

// A clean restart (the reset report says why, main/resets_esp32.c).
void watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t delay_ms);

// The update watchdog is the task watchdog on the ESP32 (main/ota_esp32.c).
void watchdog_update(void);

#endif
