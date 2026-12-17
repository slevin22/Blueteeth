/*
 * BTstack configuration for Blueteeth nodes on the ESP32.
 *
 * The node's limits and features are the Pico build's (../../config/
 * btstack_config.h): 8 devices at once, the same pools. The rest is what
 * BTstack's ESP32 port needs (FreeRTOS, its TLV store on NVS). The build
 * copies this over the port's own btstack_config.h (../CMakeLists.txt).
 */

#ifndef BTSTACK_CONFIG_H
#define BTSTACK_CONFIG_H

#include "sdkconfig.h"

// ESP32 port
#define HAVE_FREERTOS_INCLUDE_PREFIX
#define HAVE_FREERTOS_TASK_NOTIFICATIONS
#define HAVE_EMBEDDED_TIME_MS
#define HAVE_ASSERT
#define HAVE_BTSTACK_STDIN

#ifndef CONFIG_IDF_TARGET_ESP32
#error "Blueteeth nodes need Bluetooth Classic: the original ESP32 only"
#endif
#define ENABLE_CLASSIC
#define ENABLE_BLE

// Logging. BTstack's info log prints keys, so it stays off (standards §1.2).
#define ENABLE_LOG_ERROR
#define ENABLE_PRINTF_HEXDUMP

// As the Pico build
#define ENABLE_LE_CENTRAL
#define ENABLE_LE_PERIPHERAL
#define ENABLE_LE_SECURE_CONNECTIONS
// Not ENABLE_LE_PRIVACY_ADDRESS_RESOLUTION (the Pico has it): BTstack's own
// ESP32 setup leaves the radio's address resolution off. BTstack still
// resolves private addresses itself.
#define ENABLE_LE_DATA_LENGTH_EXTENSION
#define ENABLE_GATT_CLIENT_PAIRING
// BTstack's default way of finding the "send reports" setting (CCC) never
// finishes on a device that lists its descriptors one at a time: it finds the
// setting, keeps searching, and forgets it (gatt_client.c, SDK 2.2.0). Seen on
// a "BT5.0 KB" keyboard, which paired and then timed out, 2026-12-16. This one
// asks for the setting by its type.
#define ENABLE_GATT_LEGACY_CCC_DISCOVERY
#define ENABLE_L2CAP_LE_CREDIT_BASED_FLOW_CONTROL_MODE
#define ENABLE_L2CAP_ENHANCED_RETRANSMISSION_MODE
#define ENABLE_MICRO_ECC_FOR_LE_SECURE_CONNECTIONS
// AES-128 comes from the radio (HCI LE Encrypt), as BTstack does by default.

// RAM is short with Wi-Fi and Bluetooth both on (docs/esp32.md, "Memory"):
// connection records come from the heap, only for links that exist (BTstack's
// own ESP32 setup does this), and an L2CAP packet is at most 1021 bytes, the
// radio's largest single (3-DH5) packet, instead of the Pico's 1691.
#define HAVE_MALLOC
#define HCI_ACL_PAYLOAD_SIZE (1021 + 4)

// No MAX_NR_* for connections, L2CAP, GATT and HID: with HAVE_MALLOC their
// records come from the heap as links open (a pool for any that is set).
// The node itself still takes at most 8 devices (node_settings.h).
#define MAX_NR_SM_LOOKUP_ENTRIES    8
#define MAX_NR_WHITELIST_ENTRIES    16
#define MAX_NR_LE_DEVICE_DB_ENTRIES 16

// The largest ACL packet the radio may hand the host, and how many at a time
// (the port's receive ring, ~3 KB). Don't shrink the length to save memory:
// with 259 the radio never delivered a controller's data and every link timed
// out (up to 0.11.32). BTstack's own ESP32 setup has 1024 x 20, ~22 KB, for
// which there is no room.
#define ENABLE_HCI_CONTROLLER_TO_HOST_FLOW_CONTROL
#define HCI_HOST_ACL_PACKET_LEN 1024
#define HCI_HOST_ACL_PACKET_NUM 3
#define HCI_HOST_SCO_PACKET_LEN 60
#define HCI_HOST_SCO_PACKET_NUM 0

#define NVM_NUM_DEVICE_DB_ENTRIES 16
#define NVM_NUM_LINK_KEYS         16

#define MAX_ATT_DB_SIZE 512

#define HCI_RESET_RESEND_TIMEOUT_MS 1000

#endif // BTSTACK_CONFIG_H
