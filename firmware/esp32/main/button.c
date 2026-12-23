/*
 * The board's button (bootsel.h): on a GPIO (main/boards.h), so unlike the
 * Pico's it can be read at any time.
 */

#include "button.h"

#include "boards.h"
#include "bootsel.h"
#include "driver/gpio.h"

void button_init(void)
{
    gpio_config_t pin = {
        .pin_bit_mask = 1ULL << BOARD_BUTTON_GPIO,
        .mode         = GPIO_MODE_INPUT,
        .pull_up_en   = GPIO_PULLUP_DISABLE, // the board's own (GPIO 34-39 have none)
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type    = GPIO_INTR_DISABLE,
    };
    gpio_config(&pin);
}

// Pressed pulls the pin low.
bool bootsel_read(bool *pressed)
{
    *pressed = gpio_get_level(BOARD_BUTTON_GPIO) == 0;
    return true;
}
