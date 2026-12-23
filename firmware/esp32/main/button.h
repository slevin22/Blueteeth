/*
 * The board's button's pin. What presses do: bootsel.h.
 */

#ifndef BLUETEETH_ESP32_BUTTON_H
#define BLUETEETH_ESP32_BUTTON_H

// Sets the pin up. Call once, before bootsel_init.
void button_init(void);

#endif
