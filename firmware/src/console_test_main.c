/*
 * Blueteeth firmware, console test image (docs/console-usb-plan.md, step 1).
 *
 * Does a Nintendo Switch take a Pimoroni as four wired Pro Controllers? The
 * controllers do nothing by themselves. A press of the BOOTSEL button has
 * each in turn press L and R together, how a controller joins on the
 * console's Change Grip/Order screen, then the D-pad once each way: about ten
 * seconds. Nothing else is ever pressed, so nothing is started or bought.
 *
 * What the console asks is kept in flash (console_log.h). Bluetooth and Wi-Fi
 * stay off; the radio chip is only there for its LED: slow blink = no console,
 * on = the console uses at least one controller, fast blink = pressing.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "bootsel.h"
#include "console_log.h"
#include "console_usb.h"
#include "pico/cyw43_arch.h"
#include "pico/stdlib.h"
#include "tusb.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    TEST_BUTTON_MS = 50, // how often the button is read
    TEST_SLOW_MS   = 500,
    TEST_FAST_MS   = 100,
    TEST_LOG_BYTES = 24, // of each report, enough for a subcommand and its arguments

    OUT_RUMBLE = 0x10, // rumble alone: many a second, so not logged
};

typedef struct {
    uint32_t buttons;
    uint16_t for_ms;
} test_step_t;

// What one controller presses, about 2.4 s.
static const test_step_t TEST_STEPS[] = {
    {PRO_PAD_L | PRO_PAD_R, 400}, {0, 800}, {PRO_PAD_UP, 150},   {0, 150},
    {PRO_PAD_RIGHT, 150},         {0, 150}, {PRO_PAD_DOWN, 150}, {0, 150},
    {PRO_PAD_LEFT, 150},          {0, 150},
};
enum { TEST_STEP_COUNT = sizeof TEST_STEPS / sizeof TEST_STEPS[0] };

// =============================================================================
// State
// =============================================================================

static bool     test_pressing; // the sequence is running
static uint8_t  test_pad;
static size_t   test_step;
static uint32_t test_next_ms;

// =============================================================================
// Helpers
// =============================================================================

static void test_on_report(uint8_t pad, const uint8_t *report, size_t length)
{
    if (length == 0 || report[0] == OUT_RUMBLE) {
        return;
    }
    char   text[2 * TEST_LOG_BYTES + 1] = "";
    size_t shown                        = length < TEST_LOG_BYTES ? length : TEST_LOG_BYTES;
    for (size_t i = 0; i < shown; i++) {
        snprintf(&text[2 * i], 3, "%02x", report[i]);
    }
    console_log_line("pad %u got %u: %s", pad + 1u, (unsigned)length, text);
}

static void test_hold(uint8_t pad, uint32_t buttons)
{
    pro_pad_state_t state = PRO_PAD_NEUTRAL;
    state.buttons         = buttons;
    console_usb_set_state(pad, &state);
}

static void test_start_step(uint32_t now_ms)
{
    test_hold(test_pad, TEST_STEPS[test_step].buttons);
    test_next_ms = now_ms + TEST_STEPS[test_step].for_ms;
}

// Moves the sequence on when it's time.
static void test_run_steps(uint32_t now_ms)
{
    if (!test_pressing || (int32_t)(now_ms - test_next_ms) < 0) {
        return;
    }
    if (++test_step == TEST_STEP_COUNT) {
        test_step = 0;
        if (++test_pad == CONSOLE_USB_PADS) {
            test_pressing = false;
            console_log_line("sequence done");
            return;
        }
    }
    test_start_step(now_ms);
}

static void test_read_button(uint32_t now_ms)
{
    static uint32_t next_ms;
    static bool     was_down;
    bool            down;
    if ((int32_t)(now_ms - next_ms) < 0 || !bootsel_read(&down)) {
        return;
    }
    next_ms = now_ms + TEST_BUTTON_MS;
    if (down && !was_down && !test_pressing) {
        test_pressing = true;
        test_pad      = 0;
        test_step     = 0;
        console_log_line("button: sequence starts");
        test_start_step(now_ms);
    }
    was_down = down;
}

// Notes the USB port's comings and goings, and which controllers are used.
static void test_note_changes(void)
{
    static bool    mounted;
    static bool    suspended;
    static uint8_t used;
    uint8_t        now_used = 0;
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        now_used |= (uint8_t)(console_usb_in_use(i) ? 1u << i : 0);
    }
    if (tud_mounted() != mounted || tud_suspended() != suspended || now_used != used) {
        mounted   = tud_mounted();
        suspended = tud_suspended();
        used      = now_used;
        console_log_line("usb: %s%s, controllers in use 0x%x", mounted ? "on" : "off",
                         suspended ? ", asleep" : "", used);
    }
}

static void test_show_light(uint32_t now_ms)
{
    static int shown  = -1; // written only when it changes: a bus transfer each
    bool       in_use = false;
    for (uint8_t i = 0; i < CONSOLE_USB_PADS; i++) {
        in_use = in_use || console_usb_in_use(i);
    }
    bool on = in_use;
    if (test_pressing) {
        on = now_ms / TEST_FAST_MS % 2 == 0;
    } else if (!in_use) {
        on = now_ms / TEST_SLOW_MS % 2 == 0;
    }
    if (shown != (int)on) {
        cyw43_arch_gpio_put(CYW43_WL_GPIO_LED_PIN, on);
        shown = on;
    }
}

// =============================================================================
// TinyUSB callbacks
// =============================================================================

const uint8_t *tud_descriptor_device_cb(void)
{
    return console_usb_device_descriptor();
}

const uint8_t *tud_descriptor_configuration_cb(uint8_t index)
{
    (void)index;
    return console_usb_configuration();
}

const uint16_t *tud_descriptor_string_cb(uint8_t index, uint16_t language)
{
    (void)language;
    return console_usb_string(index);
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
    console_log_init();
    bool light = cyw43_arch_init() == 0; // the test works without its LED too
    console_log_line("light %s", light ? "ready" : "failed");
    static const console_usb_events_t EVENTS = {.on_report = &test_on_report};
    console_usb_init(&CONSOLE_KINDS_DEFAULT, &EVENTS);
    tusb_init();

    while (true) {
        uint32_t now_ms = to_ms_since_boot(get_absolute_time());
        console_usb_task();
        test_read_button(now_ms);
        test_run_steps(now_ms);
        test_note_changes();
        console_log_task();
        if (light) {
            test_show_light(now_ms);
        }
    }
}
