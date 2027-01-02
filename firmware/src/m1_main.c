/*
 * Blueteeth firmware, M1 address-cloning image (plan §7, M1).
 *
 * The go/no-go test for the whole design: two nodes share one Bluetooth
 * identity (address, IR/ER, bonds), and a device paired with node A
 * reconnects to node B without pairing again.
 *
 * Each node is a Classic and LE HID host driven from the serial console.
 * Identity and bonds are copied from A to B by hand with `export` and
 * `import` (secure sync between nodes comes in M6).
 *
 * LED: slow blink = idle, fast blink = scanning, solid = a device connected;
 * three flashes every 2 s while Bluetooth is switched off (Quiet: three short
 * blips every 4 s);
 * off if the Nodes page turned the status light off, or Quiet: solid while a
 * device is connected, otherwise off with an 80 ms blink every 4 s. A fast blink while it asks the node to identify
 * itself, or while pairing from the BOOTSEL button looks for a device and
 * pairs it, is shown whatever the setting; Quiet also shows the fast blink
 * of pairing from the window.
 *
 * The LED is on the CYW43's GPIO, so each change is a bus transaction to
 * the radio chip: it is written only when it changes (two writes per Quiet
 * blink), never dimmed by switching it quickly.
 */

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "btstack.h"
#include "console.h"
#include "discovery.h"
#include "hci_dump_embedded_stdout.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "switch2_wake.h"
#include "tv_node.h"
#include "identity.h"
#include "light.h"
#include "node_settings.h"
#include "radio.h"
#include "tunnel_msg.h"
#include "pico/cyw43_arch.h"
#if BLUETEETH_WIFI
#include "net_link.h"
#include "wifi.h"
#endif
#include "hardware/watchdog.h"
#include "pico/stdlib.h"
#include "pico/unique_id.h"
#if BLUETEETH_USB_LINK
#include "bootsel.h"
#if BLUETEETH_CONSOLE_USB
#include "console_node.h"
#include "pad_node.h"
#include "tunnel_node.h"
#if LIB_PICO_STDIO_UART
#include "pico/stdio_uart.h"
#endif
#endif
#include "pairing.h"
#include "usb_link.h"
#if BLUETEETH_OTA
#include "ota.h"
#include "resets.h"
#endif
#endif
#if BLUETEETH_WIFI
#include "node_page.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    M1_LED_SLOW_MS        = 500,
    M1_LED_FAST_MS        = 100,
    M1_LED_CHECK_MS       = 100,  // how often a solid LED re-checks the state
    M1_LED_QUIET_ON_MS    = 80,   // Quiet: one short blink...
    M1_LED_QUIET_EVERY_MS = 4000, // ...this often
    // Bluetooth switched off (Nodes page): three flashes, then a pause.
    M1_LED_TRIPLE_ON_MS        = 150,
    M1_LED_TRIPLE_GAP_MS       = 150,
    M1_LED_TRIPLE_EVERY_MS     = 2000,
    M1_LED_TRIPLE_QUIET_ON_MS  = 60, // Quiet: three short blips...
    M1_LED_TRIPLE_QUIET_GAP_MS = 140,
    M1_RADIO_RETRY_MS  = 10000, // before a restart when the radio won't start
#if BLUETEETH_USB_LINK
    M1_CONSOLE_WAIT_MS = 3000, // lets a waiting terminal see the boot messages
#endif
};

// =============================================================================
// State
// =============================================================================

static btstack_timer_source_t                 m1_led_timer;
static btstack_packet_callback_registration_t m1_hci_registration;
static bool                                   m1_led_on;
static bool                                   m1_led_written; // the LED has been set once
static bool                                   m1_led_shown;   // ...and shows this
static uint32_t                               m1_quiet_next_ms; // Quiet: the next blink starts

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

// Quiet: off, but on for M1_LED_QUIET_ON_MS every M1_LED_QUIET_EVERY_MS.
// Returns when to look again (at most M1_LED_CHECK_MS, so a fast blink
// still starts at once).
static uint32_t m1_quiet(void)
{
    uint32_t now = btstack_run_loop_get_time_ms();
    if (m1_led_on) {
        m1_led_on = false; // the blink's 80 ms are up
        return M1_LED_CHECK_MS;
    }
    int32_t wait = (int32_t)(m1_quiet_next_ms - now);
    if (wait <= 0 || wait > M1_LED_QUIET_EVERY_MS) { // due, or the clock was reset
        m1_led_on        = true;
        m1_quiet_next_ms = now + M1_LED_QUIET_EVERY_MS;
        return M1_LED_QUIET_ON_MS;
    }
    return wait < M1_LED_CHECK_MS ? (uint32_t)wait : M1_LED_CHECK_MS;
}

// Bluetooth off: three flashes every M1_LED_TRIPLE_EVERY_MS (Quiet: three
// short blips every M1_LED_QUIET_EVERY_MS), from the run loop's clock. Sets
// m1_led_on; returns when to look again (at most M1_LED_CHECK_MS).
static uint32_t m1_triple(bool quiet)
{
    uint32_t on     = quiet ? M1_LED_TRIPLE_QUIET_ON_MS : M1_LED_TRIPLE_ON_MS;
    uint32_t step   = on + (quiet ? M1_LED_TRIPLE_QUIET_GAP_MS : M1_LED_TRIPLE_GAP_MS);
    uint32_t every  = quiet ? M1_LED_QUIET_EVERY_MS : M1_LED_TRIPLE_EVERY_MS;
    uint32_t phase  = btstack_run_loop_get_time_ms() % every;
    uint32_t next;
    if (phase < 3 * step) {
        uint32_t in_step = phase % step;
        m1_led_on        = in_step < on;
        next             = m1_led_on ? on - in_step : step - in_step;
    } else {
        m1_led_on = false;
        next      = every - phase;
    }
    return next < M1_LED_CHECK_MS ? next : M1_LED_CHECK_MS;
}

#if BLUETEETH_CONSOLE_USB
// A console's node: whether it has its server, and until then what it waits
// for.
static light_show_t m1_console_show(void)
{
    if (pad_node_on() && pad_node_pairing()) {
        return LIGHT_SHOW_PAIRING;
    }
    if (tunnel_node_service_present()) {
        return console_node_in_use() ? LIGHT_SHOW_CONNECTED : LIGHT_SHOW_NO_CONSOLE;
    }
    return wifi_sta_link_up() ? LIGHT_SHOW_SEARCHING : LIGHT_SHOW_JOINING;
}
#endif

static light_look_t m1_look(uint8_t light)
{
    light_look_t look = {light_can(), LIGHT_LEVEL_MAX, light == TUNNEL_LIGHT_QUIET, false};
    if (!light_is_board()) {
        look.level = node_settings_light_level();
    }
#if BLUETEETH_CONSOLE_USB
    look.console = console_node_on() || pad_node_on();
#endif
    return look;
}

// A fitted light (light.h): the same states as the blinks below, as
// light_plan.h shows them.
static uint32_t m1_fitted_light(uint8_t light)
{
    bool quiet   = light == TUNNEL_LIGHT_QUIET;
    bool urgent  = false; // shown even with the light off, as the fast blink
    bool looking = discovery_active();
#if BLUETEETH_USB_LINK
    urgent = pairing_button_busy() || (quiet && pairing_busy());
#endif
#if BLUETEETH_WIFI
    urgent = urgent || node_page_setup_active();
#endif
    urgent = urgent || (quiet && looking);
    light_show_t show;
    if (node_settings_identifying()) {
        show = LIGHT_SHOW_IDENTIFY;
    } else if (urgent) {
        show = LIGHT_SHOW_PAIRING;
    } else if (light == TUNNEL_LIGHT_OFF) {
        show = LIGHT_SHOW_OFF;
#if BLUETEETH_CONSOLE_USB
    } else if (console_node_on() || pad_node_on()) {
        show = m1_console_show();
#endif
    } else if (!radio_running()) {
        show = LIGHT_SHOW_BT_OFF;
    } else if (hid_classic_connected_count() + hid_le_connected_count() > 0) {
        show = LIGHT_SHOW_CONNECTED;
    } else if (looking) {
        show = LIGHT_SHOW_PAIRING;
    } else {
        show = LIGHT_SHOW_STANDBY;
    }
    uint32_t next_ms;
    light_put(light_frame(show, m1_look(light), btstack_run_loop_get_time_ms(), &next_ms));
    return next_ms;
}

static void m1_on_led(btstack_timer_source_t *timer)
{
    uint32_t next_ms;
    uint8_t  light = node_settings_light();
#if BLUETEETH_CONSOLE_USB
    light_show_t confirm;
    uint32_t     since_ms;
    if (console_node_confirming(&confirm, &since_ms)) { // with the light off too
        light_rgb_t frame = light_frame(confirm, m1_look(light), since_ms, &next_ms);
        if (light_is_board()) {
            m1_led_on = frame.red > 0;
            cyw43_arch_gpio_put(CYW43_WL_GPIO_LED_PIN, m1_led_on);
            m1_led_shown   = m1_led_on;
            m1_led_written = true;
        } else {
            light_put(frame);
        }
        btstack_run_loop_set_timer(timer, next_ms);
        btstack_run_loop_add_timer(timer);
        return;
    }
#endif
    if (!light_is_board()) {
        if (m1_led_written && m1_led_shown) {
            cyw43_arch_gpio_put(CYW43_WL_GPIO_LED_PIN, false); // the board's LED stays dark
            m1_led_shown = false;
        }
        btstack_run_loop_set_timer(timer, m1_fitted_light(light));
        btstack_run_loop_add_timer(timer);
        return;
    }
    bool fast = node_settings_identifying();
#if BLUETEETH_USB_LINK
    fast = fast || pairing_button_busy();
    if (light == TUNNEL_LIGHT_QUIET) {
        fast = fast || pairing_busy(); // pairing from the window
    }
#endif
#if BLUETEETH_WIFI
    fast = fast || node_page_setup_active(); // Wi-Fi setup network open
#endif
    if (light == TUNNEL_LIGHT_QUIET) {
        fast = fast || discovery_active();
    }
    if (fast) {
        m1_led_on = !m1_led_on;
        next_ms   = M1_LED_FAST_MS;
    } else if (light == TUNNEL_LIGHT_OFF) {
        m1_led_on = false;
        next_ms   = M1_LED_CHECK_MS;
#if BLUETEETH_CONSOLE_USB
    } else if (console_node_on() || pad_node_on()) {
        light_rgb_t frame = light_frame(m1_console_show(), m1_look(light),
                                        btstack_run_loop_get_time_ms(), &next_ms);
        m1_led_on = frame.red > 0; // one colour: all three are the same
#endif
    } else if (!radio_running()) {
        next_ms = m1_triple(light == TUNNEL_LIGHT_QUIET);
    } else if (hid_classic_connected_count() + hid_le_connected_count() > 0) {
        m1_led_on = true; // solid, in Quiet too
        next_ms   = M1_LED_CHECK_MS;
    } else if (light == TUNNEL_LIGHT_QUIET) {
        next_ms = m1_quiet();
    } else {
        m1_led_on = !m1_led_on;
        next_ms   = discovery_active() ? M1_LED_FAST_MS : M1_LED_SLOW_MS;
    }
    if (!m1_led_written || m1_led_shown != m1_led_on) {
        cyw43_arch_gpio_put(CYW43_WL_GPIO_LED_PIN, m1_led_on);
        m1_led_shown   = m1_led_on;
        m1_led_written = true;
    }
    btstack_run_loop_set_timer(timer, next_ms);
    btstack_run_loop_add_timer(timer);
}

static void m1_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE) {
        return;
    }
    switch (btstack_event_state_get_state(packet)) {
    case HCI_STATE_WORKING:
        printf("[m1] radio on\n");
        identity_print_status();
        break;
    case HCI_STATE_OFF:
        printf("[m1] radio off\n");
        break;
    default:
        break;
    }
}

// =============================================================================
// Entry point
// =============================================================================

int main(void)
{
#if BLUETEETH_OTA
    resets_init(); // first: why the last boot ended (docs/ota.md, "extra resets")
#endif
    bool as_console = false; // the USB port is a game console's (console_node.h)
#if BLUETEETH_CONSOLE_USB
    as_console = console_node_init();
#endif
    if (as_console) {
#if LIB_PICO_STDIO_UART
        stdio_uart_init(); // no serial console on USB
#endif
    } else {
#if BLUETEETH_USB_LINK
        usb_link_init(); // before stdio, which expects TinyUSB running
#endif
        stdio_init_all();
#if BLUETEETH_USB_LINK
        usb_link_wait_for_console(M1_CONSOLE_WAIT_MS);
#endif
    }

    char board_id[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(board_id, sizeof board_id);
    printf("[m1] Blueteeth M1 address cloning, board %s, unique ID %s\n", BLUETEETH_BOARD_NAME, board_id);
#if BLUETEETH_OTA
    resets_print();
#endif

    // Also sets up BTstack on the CYW43 transport and the flash TLV store.
    if (cyw43_arch_init() != 0) {
        printf("[m1] CYW43 init failed; restarting in 10 s\n");
        sleep_ms(M1_RADIO_RETRY_MS);
        watchdog_reboot(0, 0, 0);
        while (true) {
            tight_loop_contents();
        }
    }
#if BLUETEETH_CONSOLE_USB
    if (as_console) {
        // Before the radio and Wi-Fi: a console that wakes looks for its
        // controllers. No frames come this way, so nothing races (see below).
        usb_link_init();
        usb_link_start();
    }
#endif

#if BLUETEETH_DEBUG_HCI_DUMP
    printf("[m1] DEBUG BUILD: the HCI dump below contains keys; don't share it\n");
    hci_dump_init(hci_dump_embedded_stdout_get_instance());
#endif

    l2cap_init();
    sm_init();
    // A display and a keyboard, through the window (PAIR_PROMPT): keyboards
    // show a passkey to type in, devices with a display ask the window to
    // confirm a number or take their passkey, and devices without (controllers,
    // mice) use Just Works as before. Secure Connections preferred; always bond.
    sm_set_io_capabilities(IO_CAPABILITY_KEYBOARD_DISPLAY);
    sm_set_authentication_requirements(SM_AUTHREQ_SECURE_CONNECTION | SM_AUTHREQ_BONDING);
    gatt_client_init();

    // LE connections use the shared public address, never a random one, so
    // every node looks the same to a device (plan §3.1).
    gap_random_address_set_mode(GAP_RANDOM_ADDRESS_TYPE_OFF);

    bool as_pad = false; // it is a controller, and takes none (pad_node.h)
#if BLUETEETH_CONSOLE_USB
    as_pad = pad_node_on();
    if (as_pad) {
        pad_node_init();
    }
#endif
    if (!as_pad) {
        hid_classic_init();
        hid_le_init();
#if BLUETEETH_USB_LINK
        switch2_wake_init();
#if BLUETEETH_TV
        tv_node_init();
#endif
#endif
        discovery_init();
    }

    m1_hci_registration.callback = &m1_on_hci_event;
    hci_add_event_handler(&m1_hci_registration);

    light_begin(); // a fitted light, if the Nodes page described one
    btstack_run_loop_set_timer_handler(&m1_led_timer, &m1_on_led);
    btstack_run_loop_set_timer(&m1_led_timer, M1_LED_SLOW_MS);
    btstack_run_loop_add_timer(&m1_led_timer);

    console_init();
#if BLUETEETH_OTA
    resets_start();
    ota_init();
#endif
#if BLUETEETH_USB_LINK
    bootsel_init(); // a short press pairs, a long one cancels (§17)
#endif
    radio_start(); // Bluetooth on, unless switched off from the Nodes page
#if BLUETEETH_WIFI
    wifi_init();
    net_link_init();
    node_page_init(); // the node's own status page, and Wi-Fi setup (docs/gui-plan.md)
#endif
#if BLUETEETH_USB_LINK
    // Last: the service's frames are handled from interrupt level (the
    // CYW43 background async context) as soon as this runs, and nothing above
    // may race with them. A SYNC that came in before ota_init() started the
    // watchdog twice and corrupted the timer list (docs/ota.md, "extra resets").
    if (!as_console) {
        usb_link_start();
        printf("[m1] USB tunnel on; waiting for the service\n");
    }
#endif
    btstack_run_loop_execute();
    return 0;
}
