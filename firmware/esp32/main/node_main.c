/*
 * Blueteeth node firmware on the ESP32 (docs/esp32.md): the Pico node's
 * m1_main.c, started the same way, on ESP-IDF.
 *
 * Status light (the board's RGB LED, main/status_led.c), the owner's scheme:
 *   slow blue pulse    standing by
 *   flashing blue      pairing, Identify, discovery, the Wi-Fi setup network
 *   dim solid blue     a device connected and working
 * As on the Pico, the Nodes page may turn it off, or Quiet (a short blip
 * every 4 s, solid while a device is connected); Identify and pairing from
 * the button flash whatever the setting.
 *
 * The Bluetooth address: the shared identity's address (identity.c) is
 * handed to the radio here, before it starts. An import while running
 * restarts Bluetooth, which usually takes the new one; if the radio still
 * reports the old one, the node restarts.
 */

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "boards.h"
#include "bootsel.h"
#include "button.h"
#include "btstack.h"
#include "btstack_port_esp32.h"
#include "console.h"
#include "discovery.h"
#include "esp_event.h"
#include "esp_log.h"
#include "esp_mac.h"
#include "esp_netif.h"
#include "esp_system.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "switch2_wake.h"
#include "identity.h"
#include "net_link.h"
#include "node_page.h"
#include "node_settings.h"
#include "nvs_flash.h"
#include "ota.h"
#include "pairing.h"
#include "pico/unique_id.h"
#include "radio.h"
#include "resets.h"
#include "status_led.h"
#include "tunnel_msg.h"
#include "usb_link.h"
#include "wifi.h"

void blueteeth_big_lock(void);
void blueteeth_big_unlock(void);

enum {
    NODE_LED_CHECK_MS = 100,
};

static btstack_timer_source_t                 node_led_timer;
static btstack_packet_callback_registration_t node_hci_registration;
#if BLUETEETH_HCI_TRACE
// The HCI trace (-DBLUETEETH_HCI_TRACE=ON): BTstack's text dump, less the
// advertising reports and packet-count events, which would swamp the
// serial link.
#include "hci_dump.h"
#include "hci_dump_embedded_stdout.h"

static const hci_dump_t *node_trace_base;

// How much of a packet may be printed: never key material (the trace goes
// to the service's log) nor what a device sends (a keyboard's keys).
static uint16_t node_trace_length(uint8_t type, const uint8_t *packet, uint16_t len)
{
    uint16_t keep = len;
    if (type == HCI_ACL_DATA_PACKET) {
        // Headers and the ATT or L2CAP opcode; for pairing (SMP, channels 6
        // and 7) the headers alone.
        bool smp = len >= 8 && (packet[6] == 6 || packet[6] == 7) && packet[7] == 0;
        keep     = smp ? 8 : 9;
    } else if (type == HCI_COMMAND_DATA_PACKET && len >= 2) {
        switch (packet[0] | packet[1] << 8) {
        case 0x2017: // LE Encrypt (an IRK)
        case 0x2019: // LE Enable Encryption (the LTK)
        case 0x201A: // LE Long Term Key Request Reply
        case 0x2027: // LE Add Device To Resolving List (IRKs)
        case 0x040B: // Link Key Request Reply
        case 0x040D: // PIN Code Request Reply
        case 0x0C11: // Write Stored Link Key
            keep = 3;
            break;
        default:
            break;
        }
    } else if (type == HCI_EVENT_PACKET && len >= 2) {
        bool encrypted = len >= 5 && packet[0] == HCI_EVENT_COMMAND_COMPLETE && packet[3] == 0x17 &&
                         packet[4] == 0x20;
        if (encrypted) {
            keep = 6;
        } else if (packet[0] == HCI_EVENT_LINK_KEY_NOTIFICATION ||
                   packet[0] == HCI_EVENT_RETURN_LINK_KEYS) {
            keep = 2;
        }
    }
    return keep < len ? keep : len;
}

static void node_trace_packet(uint8_t type, uint8_t in, uint8_t *packet, uint16_t len)
{
    if (type == HCI_EVENT_PACKET && len >= 3) {
        if (packet[0] == HCI_EVENT_NUMBER_OF_COMPLETED_PACKETS ||
            (packet[0] == HCI_EVENT_LE_META &&
             (packet[2] == HCI_SUBEVENT_LE_ADVERTISING_REPORT ||
              packet[2] == HCI_SUBEVENT_LE_EXTENDED_ADVERTISING_REPORT))) {
            return;
        }
    }
    node_trace_base->log_packet(type, in, packet, node_trace_length(type, packet, len));
}

static void node_trace_message(int level, const char *format, va_list args)
{
    node_trace_base->log_message(level, format, args);
}

static void node_trace_start(void)
{
    static hci_dump_t trace;
    node_trace_base  = hci_dump_embedded_stdout_get_instance();
    trace            = *node_trace_base;
    trace.log_packet = &node_trace_packet;
    trace.log_message = &node_trace_message;
    hci_dump_init(&trace);
    printf("[node] HCI trace on\n");
}
#endif

static bd_addr_t                              node_boot_address; // given to the radio at boot

// =============================================================================
// Status light
// =============================================================================

static void node_on_led(btstack_timer_source_t *timer)
{
    uint8_t light = node_settings_light();
    bool    fast  = node_settings_identifying() || pairing_button_busy() ||
                node_page_setup_active();
    if (light != TUNNEL_LIGHT_OFF) {
        fast = fast || pairing_busy() || discovery_active(); // pairing from the window
    }
    led_state_t state;
    if (fast) {
        state = LED_PAIRING;
    } else if (light == TUNNEL_LIGHT_OFF) {
        state = LED_OFF;
    } else if (hid_classic_connected_count() + hid_le_connected_count() > 0) {
        state = LED_CONNECTED;
    } else if (light == TUNNEL_LIGHT_QUIET) {
        state = LED_QUIET;
    } else {
        state = LED_STANDBY;
    }
    status_led_set(state);
    btstack_run_loop_set_timer(timer, NODE_LED_CHECK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Bluetooth address
// =============================================================================

// Before the radio starts: the shared address, if one was imported.
static void node_apply_address(void)
{
    identity_address(node_boot_address);
    if (!identity_imported()) {
        return;
    }
    esp_err_t err = esp_iface_mac_addr_set(node_boot_address, ESP_MAC_BT);
    if (err != ESP_OK) {
        printf("[node] can't give the radio the shared address (%s)\n", esp_err_to_name(err));
    }
}

static void node_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                              uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    if (hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE) {
        return;
    }
    switch (btstack_event_state_get_state(packet)) {
    case HCI_STATE_WORKING: {
        printf("[node] radio on\n");
        identity_print_status();
        bd_addr_t wanted;
        identity_address(wanted);
        bd_addr_t actual;
        gap_local_bd_addr(actual);
        if (memcmp(wanted, actual, BD_ADDR_LEN) != 0) {
            // An import changed the address and the radio didn't take it
            // when Bluetooth restarted (it usually does: the controller
            // reads the MAC each time it starts): restart the node.
            printf("[node] new shared address; restarting to use it\n");
            fflush(stdout);
            resets_planned(RESET_PLANNED_CONSOLE);
            esp_restart();
        }
        break;
    }
    case HCI_STATE_OFF:
        printf("[node] radio off\n");
        break;
    default:
        break;
    }
}

// =============================================================================
// Entry point
// =============================================================================

void app_main(void)
{
    resets_init(); // first: why the last boot ended

    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        nvs_flash_erase();
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);
    ESP_ERROR_CHECK(esp_netif_init()); // lwIP's thread, and the big lock
    ESP_ERROR_CHECK(esp_event_loop_create_default());

    usb_link_init(); // stdout from here on goes through the link
    esp_log_level_set("*", ESP_LOG_WARN);
    status_led_start();

    char board_id[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    pico_get_unique_board_id_string(board_id, sizeof board_id);
    printf("[node] Blueteeth %d.%d.%d, board %s, unique ID %s\n", BLUETEETH_VERSION_MAJOR,
           BLUETEETH_VERSION_MINOR, BLUETEETH_VERSION_PATCH, BLUETEETH_BOARD_NAME, board_id);
    resets_print();

    // BTstack's run loop, the ESP32 radio's transport and the TLV store (NVS).
    btstack_init();
#if BLUETEETH_HCI_TRACE
    node_trace_start();
#endif

    // Everything below may touch lwIP; the run loop takes the lock itself.
    blueteeth_big_lock();

    l2cap_init();
    sm_init();
    sm_set_io_capabilities(IO_CAPABILITY_KEYBOARD_DISPLAY);
    sm_set_authentication_requirements(SM_AUTHREQ_SECURE_CONNECTION | SM_AUTHREQ_BONDING);
    gatt_client_init();
    gap_random_address_set_mode(GAP_RANDOM_ADDRESS_TYPE_OFF);

    hid_classic_init();
    hid_le_init();
    switch2_wake_init();
    discovery_init();

    node_hci_registration.callback = &node_on_hci_event;
    hci_add_event_handler(&node_hci_registration);

    btstack_run_loop_set_timer_handler(&node_led_timer, &node_on_led);
    btstack_run_loop_set_timer(&node_led_timer, NODE_LED_CHECK_MS);
    btstack_run_loop_add_timer(&node_led_timer);

    console_init();
    resets_start();
    ota_init();
    button_init();
    bootsel_init(); // the board's button: a short press pairs, a long one cancels
    node_apply_address();
    radio_start();
    wifi_init();
    net_link_init();
    node_page_init();
    usb_link_start();
    printf("[node] serial link on; waiting for the service\n");

    blueteeth_big_unlock();
    btstack_run_loop_execute();
}
