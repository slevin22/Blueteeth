// The status light (status_led.c).

#ifndef BLUETEETH_ESP32_STATUS_LED_H
#define BLUETEETH_ESP32_STATUS_LED_H

typedef enum {
    LED_STANDBY,   // slow dim pulse
    LED_PAIRING,   // flashing
    LED_CONNECTED, // dim solid green
    LED_QUIET,     // a short blip every 4 s
    LED_OFF,
} led_state_t;

void status_led_start(void);
void status_led_set(led_state_t state);

#endif
