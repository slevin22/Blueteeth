/*
 * BTstack configuration for the Blueteeth PC node (Windows or Linux, a USB adapter).
 *
 * Features match the Pico build (../config/btstack_config.h); only what a PC
 * needs differs: heap records, files, a USB transport.
 */

#ifndef BTSTACK_CONFIG_H
#define BTSTACK_CONFIG_H

// Platform
#define HAVE_ASSERT
#define HAVE_MALLOC
#define HAVE_POSIX_FILE_IO
#define HAVE_POSIX_TIME
#define HAVE_BTSTACK_STDIN

// BTstack's info log prints raw keys, so it stays off (standards §1.2).
#define ENABLE_LOG_ERROR
#define ENABLE_PRINTF_HEXDUMP

// Features, as the Pico build
#define ENABLE_BLE
#define ENABLE_CLASSIC
#define ENABLE_LE_CENTRAL
#define ENABLE_LE_PERIPHERAL
#define ENABLE_LE_SECURE_CONNECTIONS
#define ENABLE_LE_DATA_LENGTH_EXTENSION
#define ENABLE_GATT_CLIENT_PAIRING
// Why: ../config/btstack_config.h
#define ENABLE_GATT_LEGACY_CCC_DISCOVERY
#define ENABLE_L2CAP_LE_CREDIT_BASED_FLOW_CONTROL_MODE
#define ENABLE_L2CAP_ENHANCED_RETRANSMISSION_MODE
#define ENABLE_MICRO_ECC_FOR_LE_SECURE_CONNECTIONS
#define ENABLE_SOFTWARE_AES128

// Records come from the heap as links open; the node itself still takes at
// most 8 devices (node_settings.h).
#define MAX_NR_SM_LOOKUP_ENTRIES    8
#define MAX_NR_WHITELIST_ENTRIES    16
#define MAX_NR_LE_DEVICE_DB_ENTRIES 16

#define HCI_ACL_PAYLOAD_SIZE         (1691 + 4)
#define HCI_INCOMING_PRE_BUFFER_SIZE 14 // the USB transports'

// Bonds: link keys and the LE device database, in the TLV file.
#define NVM_NUM_DEVICE_DB_ENTRIES 16
#define NVM_NUM_LINK_KEYS         16

#define MAX_ATT_DB_SIZE 512

#define HCI_RESET_RESEND_TIMEOUT_MS 1000

#endif // BTSTACK_CONFIG_H
