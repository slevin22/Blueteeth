// The status light: the board's SK6812/WS2812 RGB LED (main/boards.h), kept
// dim. The owner's scheme, 2026-12-16, for the Pico's slow blink, fast blink
// and solid (node_main.c picks the state):
//   standing by        slow blue pulse
//   pairing            flashing blue (also Identify and the setup network)
//   connected, working dim solid blue (blue: a computer's node, as light_plan.h)
// plus the Nodes page's settings: off, and Quiet (a short dim blip every 4 s
// while standing by).

#include <stdint.h>

#include "driver/rmt_encoder.h"
#include "driver/rmt_tx.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#include "boards.h"
#include "status_led.h"

enum {
    LED_RESOLUTION  = 10000000, // RMT ticks a second: 0.1 µs
    LED_FRAME_MS    = 20,
    LED_PULSE_MS    = 3000,     // standing by: one breath
    LED_FLASH_MS    = 150,      // pairing: on, then off, this long each
    LED_PULSE_MAX   = 28,       // brightness, of 255 (doubled at the owner's ask)
    LED_FLASH_LEVEL = 48,
    LED_STEADY_LEVEL = 20,
    LED_QUIET_ON_MS = 80,       // Quiet: one blip...
    LED_QUIET_EVERY = 4000,     // ...this often
    LED_QUIET_LEVEL = 12,
};

static rmt_channel_handle_t  led_channel;
static rmt_encoder_handle_t  led_encoder;
static volatile led_state_t  led_state = LED_STANDBY;

void status_led_set(led_state_t state)
{
    led_state = state;
}

static void led_write(uint8_t red, uint8_t green, uint8_t blue)
{
    const uint8_t grb[3] = {green, red, blue}; // the LED's own order
    rmt_transmit_config_t config = {.loop_count = 0};
    if (rmt_transmit(led_channel, led_encoder, grb, sizeof grb, &config) == ESP_OK) {
        rmt_tx_wait_all_done(led_channel, 50);
    }
}

static void led_task(void *arg)
{
    (void)arg;
    uint32_t ms = 0;
    uint8_t  last[3] = {255, 255, 255};
    for (;;) {
        uint8_t rgb[3] = {0, 0, 0};
        switch (led_state) {
        case LED_STANDBY: {
            // Triangle wave, squared so the dim end lingers like a breath.
            uint32_t phase = ms % LED_PULSE_MS;
            uint32_t half  = LED_PULSE_MS / 2;
            uint32_t up    = phase < half ? phase : LED_PULSE_MS - phase; // 0..half
            rgb[2]         = (uint8_t)(2 + (LED_PULSE_MAX - 2) * up * up / (half * half));
            break;
        }
        case LED_PAIRING:
            rgb[2] = (ms / LED_FLASH_MS) % 2 == 0 ? LED_FLASH_LEVEL : 0;
            break;
        case LED_CONNECTED:
            rgb[2] = LED_STEADY_LEVEL;
            break;
        case LED_QUIET:
            rgb[2] = ms % LED_QUIET_EVERY < LED_QUIET_ON_MS ? LED_QUIET_LEVEL : 0;
            break;
        case LED_OFF:
            break;
        }
        if (rgb[0] != last[0] || rgb[1] != last[1] || rgb[2] != last[2]) {
            led_write(rgb[0], rgb[1], rgb[2]);
            last[0] = rgb[0];
            last[1] = rgb[1];
            last[2] = rgb[2];
        }
        vTaskDelay(pdMS_TO_TICKS(LED_FRAME_MS));
        ms += LED_FRAME_MS;
    }
}

void status_led_start(void)
{
    rmt_tx_channel_config_t channel = {
        .gpio_num          = BOARD_LED_GPIO,
        .clk_src           = RMT_CLK_SRC_DEFAULT,
        .resolution_hz     = LED_RESOLUTION,
        .mem_block_symbols = 64,
        .trans_queue_depth = 2,
    };
    // SK6812 bit timing: 0 is 0.3 µs high, 0.9 µs low; 1 is 0.6 µs, 0.6 µs.
    rmt_bytes_encoder_config_t bits = {
        .bit0  = {.level0 = 1, .duration0 = 3, .level1 = 0, .duration1 = 9},
        .bit1  = {.level0 = 1, .duration0 = 6, .level1 = 0, .duration1 = 6},
        .flags = {.msb_first = 1},
    };
    if (rmt_new_tx_channel(&channel, &led_channel) != ESP_OK ||
        rmt_new_bytes_encoder(&bits, &led_encoder) != ESP_OK ||
        rmt_enable(led_channel) != ESP_OK) {
        return; // no light; the test runs without it
    }
    xTaskCreate(led_task, "led", 2048, NULL, tskIDLE_PRIORITY + 1, NULL);
}
