/*
 * The status light's hardware (light.h): PWM for a plain LED or red, green
 * and blue pins; a PIO state machine for a WS2812/SK6812. The PIO program is
 * the SDK's ws2812 example, built here with the SDK's instruction encoders
 * (hardware/pio_instructions.h) rather than a .pio file.
 */
#include "light.h"

#include <stdio.h>

#include "hardware/clocks.h"
#include "hardware/gpio.h"
#include "hardware/pio.h"
#include "hardware/pio_instructions.h"
#include "hardware/pwm.h"
#include "pico/stdlib.h"

#include "node_settings.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    LIGHT_PWM_TOP = 255, // levels 0–255, as light_rgb_t
    LIGHT_PWM_HZ  = 2000,

    // WS2812 bit timing in PIO cycles (the SDK example): 1.25 µs a bit.
    LIGHT_WS_T1  = 3,
    LIGHT_WS_T2  = 3,
    LIGHT_WS_T3  = 4,
    LIGHT_WS_BIT_HZ = 800000,
};

// =============================================================================
// State
// =============================================================================

static light_fitted_t light_now;
static bool           light_started;
static PIO            light_pio;
static uint           light_sm;
static uint           light_offset;
static bool           light_pio_claimed;
static uint16_t       light_ws_program[4];
static pio_program_t  light_ws = {
    .instructions = light_ws_program,
    .length       = 4,
    .origin       = -1,
};

// =============================================================================
// Helpers
// =============================================================================

static void light_pin_bit(uint64_t *mask, int pin)
{
    if (pin >= 0 && pin < 64) {
        *mask &= ~((uint64_t)1 << pin);
    }
}

static void light_pwm_start(uint pin, bool inverted)
{
    gpio_set_function(pin, GPIO_FUNC_PWM);
    uint        slice  = pwm_gpio_to_slice_num(pin);
    pwm_config  config = pwm_get_default_config();
    float       div    = (float)clock_get_hz(clk_sys) / (float)(LIGHT_PWM_HZ * (LIGHT_PWM_TOP + 1));
    pwm_config_set_clkdiv(&config, div < 1.0f ? 1.0f : div);
    pwm_config_set_wrap(&config, LIGHT_PWM_TOP);
    if (pwm_gpio_to_channel(pin) == PWM_CHAN_A) {
        pwm_config_set_output_polarity(&config, inverted, false);
    } else {
        pwm_config_set_output_polarity(&config, false, inverted);
    }
    // The slice's other pin isn't ours: only this channel's polarity and
    // level are set, and the slice's counter settings (the same for both).
    pwm_init(slice, &config, true);
    pwm_set_gpio_level(pin, 0);
}

static void light_pin_release(uint8_t pin)
{
    if (pin != LIGHT_NO_PIN) {
        gpio_init(pin); // back to an input, its function cleared
    }
}

static void light_ws_build(void)
{
    // .side_set 1
    // bitloop: out x, 1        side 0 [T3 - 1]
    //          jmp !x do_zero  side 1 [T1 - 1]
    // do_one:  jmp bitloop     side 1 [T2 - 1]
    // do_zero: nop             side 0 [T2 - 1]
    light_ws_program[0] = (uint16_t)(pio_encode_out(pio_x, 1) | pio_encode_sideset(1, 0) |
                                     pio_encode_delay(LIGHT_WS_T3 - 1));
    light_ws_program[1] = (uint16_t)(pio_encode_jmp_not_x(3) | pio_encode_sideset(1, 1) |
                                     pio_encode_delay(LIGHT_WS_T1 - 1));
    light_ws_program[2] = (uint16_t)(pio_encode_jmp(0) | pio_encode_sideset(1, 1) |
                                     pio_encode_delay(LIGHT_WS_T2 - 1));
    light_ws_program[3] =
        (uint16_t)(pio_encode_nop() | pio_encode_sideset(1, 0) | pio_encode_delay(LIGHT_WS_T2 - 1));
}

static bool light_ws_start(uint pin)
{
    light_ws_build();
    if (!pio_claim_free_sm_and_add_program_for_gpio_range(&light_ws, &light_pio, &light_sm,
                                                          &light_offset, pin, 1, true)) {
        return false;
    }
    light_pio_claimed = true;
    pio_gpio_init(light_pio, pin);
    pio_sm_set_consecutive_pindirs(light_pio, light_sm, pin, 1, true);
    pio_sm_config config = pio_get_default_sm_config();
    sm_config_set_wrap(&config, light_offset, light_offset + 3);
    sm_config_set_sideset(&config, 1, false, false);
    sm_config_set_sideset_pins(&config, pin);
    sm_config_set_out_shift(&config, false, true, 24);
    sm_config_set_fifo_join(&config, PIO_FIFO_JOIN_TX);
    float cycles = (float)(LIGHT_WS_T1 + LIGHT_WS_T2 + LIGHT_WS_T3);
    sm_config_set_clkdiv(&config, (float)clock_get_hz(clk_sys) / (LIGHT_WS_BIT_HZ * cycles));
    pio_sm_init(light_pio, light_sm, light_offset, &config);
    pio_sm_set_enabled(light_pio, light_sm, true);
    return true;
}

static void light_release(void)
{
    if (!light_started) {
        return;
    }
    if (light_pio_claimed) {
        pio_remove_program_and_unclaim_sm(&light_ws, light_pio, light_sm, light_offset);
        light_pio_claimed = false;
    }
    for (int i = 0; i < 3; i++) {
        light_pin_release(light_now.pins[i]);
    }
    light_now     = light_fitted_board();
    light_started = false;
}

// =============================================================================
// Public API
// =============================================================================

uint64_t light_usable_pins(void)
{
    uint64_t mask = NUM_BANK0_GPIOS >= 64 ? ~(uint64_t)0 : (((uint64_t)1 << NUM_BANK0_GPIOS) - 1);
#ifdef CYW43_DEFAULT_PIN_WL_REG_ON
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_REG_ON);
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_DATA_OUT);
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_DATA_IN);
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_HOST_WAKE);
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_CLOCK);
    light_pin_bit(&mask, CYW43_DEFAULT_PIN_WL_CS);
#endif
#ifdef PICO_DEFAULT_UART_TX_PIN
    light_pin_bit(&mask, PICO_DEFAULT_UART_TX_PIN); // the console's UART: always kept
    light_pin_bit(&mask, PICO_DEFAULT_UART_RX_PIN);
#endif
#ifdef PIMORONI_PICO_PLUS2_W_PSRAM_CS_PIN
    light_pin_bit(&mask, PIMORONI_PICO_PLUS2_W_PSRAM_CS_PIN);
#endif
    return mask;
}

bool light_fitted_ok(const light_fitted_t *fitted)
{
    if (!light_fitted_valid(fitted, light_usable_pins())) {
        return false;
    }
    if (fitted->kind == LIGHT_KIND_RGB_PINS) {
        for (int i = 0; i < 3; i++) {
            for (int j = 0; j < i; j++) {
                if (pwm_gpio_to_slice_num(fitted->pins[i]) ==
                        pwm_gpio_to_slice_num(fitted->pins[j]) &&
                    pwm_gpio_to_channel(fitted->pins[i]) == pwm_gpio_to_channel(fitted->pins[j])) {
                    return false; // one PWM output for two colours
                }
            }
        }
    }
    return true;
}

void light_begin(void)
{
    light_fitted_t wanted = node_settings_light_fitted();
    light_release();
    if (!light_fitted_ok(&wanted)) {
        wanted = light_fitted_board(); // e.g. a description for another board
    }
    bool inverted = (wanted.flags & LIGHT_FLAG_INVERTED) != 0;
    switch (wanted.kind) {
    case LIGHT_KIND_PIN:
        light_pwm_start(wanted.pins[0], inverted);
        break;
    case LIGHT_KIND_RGB_PINS:
        for (int i = 0; i < 3; i++) {
            light_pwm_start(wanted.pins[i], inverted);
        }
        break;
    case LIGHT_KIND_WS2812:
        if (!light_ws_start(wanted.pins[0])) {
            printf("[light] no PIO state machine free for the WS2812; using the board's LED\n");
            wanted = light_fitted_board();
        }
        break;
    default:
        break;
    }
    light_now     = wanted;
    light_started = true;
    if (wanted.kind != LIGHT_KIND_BOARD) {
        printf("[light] fitted light: kind %u, GPIO %u\n", wanted.kind, wanted.pins[0]);
    }
}

light_can_t light_can(void)
{
    switch (light_now.kind) {
    case LIGHT_KIND_PIN:
        return LIGHT_CAN_DIM;
    case LIGHT_KIND_RGB_PINS:
    case LIGHT_KIND_WS2812:
        return LIGHT_CAN_COLOUR;
    default:
        return LIGHT_CAN_SWITCH;
    }
}

bool light_is_board(void)
{
    return light_now.kind == LIGHT_KIND_BOARD;
}

void light_put(light_rgb_t colour)
{
    switch (light_now.kind) {
    case LIGHT_KIND_PIN: {
        uint8_t one = colour.red > colour.green ? colour.red : colour.green;
        one         = one > colour.blue ? one : colour.blue;
        pwm_set_gpio_level(light_now.pins[0], one);
        break;
    }
    case LIGHT_KIND_RGB_PINS:
        pwm_set_gpio_level(light_now.pins[0], colour.red);
        pwm_set_gpio_level(light_now.pins[1], colour.green);
        pwm_set_gpio_level(light_now.pins[2], colour.blue);
        break;
    case LIGHT_KIND_WS2812: {
        uint32_t word = (light_now.flags & LIGHT_FLAG_RGB_ORDER) != 0
                            ? ((uint32_t)colour.red << 16) | ((uint32_t)colour.green << 8) | colour.blue
                            : ((uint32_t)colour.green << 16) | ((uint32_t)colour.red << 8) | colour.blue;
        if (!pio_sm_is_tx_fifo_full(light_pio, light_sm)) {
            pio_sm_put(light_pio, light_sm, word << 8u); // 24 bits, from the top
        }
        break;
    }
    default:
        break;
    }
}
