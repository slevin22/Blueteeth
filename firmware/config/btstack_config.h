/*
 * BTstack configuration for Blueteeth nodes.
 *
 * BTstack reads this header by name. ENABLE_BLE and ENABLE_CLASSIC come from
 * the pico_btstack_ble / pico_btstack_classic CMake libraries. Values follow
 * the Pico SDK examples' CYW43 settings except where noted; the limits are
 * sized for 8 simultaneous devices (the Nodes page's "most devices at once",
 * protocol/tunnel.md §13).
 */

#ifndef BTSTACK_CONFIG_H
#define BTSTACK_CONFIG_H

// =============================================================================
// Features
// =============================================================================

// BTstack's info log prints raw keys (log_info_key in sm.c, and the HCI dump
// shows link keys and LTKs inside packets). Standards §1.2: never log keys,
// so it is only on in debug builds made with -DBLUETEETH_DEBUG_HCI_DUMP=ON,
// whose logs must not be shared or kept.
#if BLUETEETH_DEBUG_HCI_DUMP
#define ENABLE_LOG_INFO
#endif
#define ENABLE_LOG_ERROR
#define ENABLE_PRINTF_HEXDUMP

// Serial console input on the run loop (btstack_stdin_pico.c).
#define HAVE_BTSTACK_STDIN

#ifdef ENABLE_BLE
#define ENABLE_LE_CENTRAL
// For a TV box (tv_node.c). Without it BTstack's hci.c (seen in 1.6.2) doesn't
// build: it reads peripheral-only state outside its #ifdef.
#define ENABLE_LE_PERIPHERAL
#define ENABLE_LE_SECURE_CONNECTIONS
#define ENABLE_LE_PRIVACY_ADDRESS_RESOLUTION
#define ENABLE_LE_DATA_LENGTH_EXTENSION
#define ENABLE_GATT_CLIENT_PAIRING
// BTstack's default way of finding the "send reports" setting (CCC) never
// finishes on a device that lists its descriptors one at a time: it finds the
// setting, keeps searching, and forgets it (gatt_client.c, 1.6.2). Seen on
// a "BT5.0 KB" keyboard, which paired and then timed out, 2026-12-16. This one
// asks for the setting by its type.
#define ENABLE_GATT_LEGACY_CCC_DISCOVERY
#define ENABLE_L2CAP_LE_CREDIT_BASED_FLOW_CONTROL_MODE
#endif

#ifdef ENABLE_CLASSIC
#define ENABLE_L2CAP_ENHANCED_RETRANSMISSION_MODE
#if BLUETEETH_MIC // voice links come to us, not to pins of the radio (audio_mic.c)
#define ENABLE_SCO_OVER_HCI
#define ENABLE_HFP_WIDE_BAND_SPEECH
#endif
#endif

// =============================================================================
// Buffers and limits
// =============================================================================

// Must be a multiple of 4 for the CYW43 transport.
#define HCI_OUTGOING_PRE_BUFFER_SIZE 4
#define HCI_ACL_CHUNK_SIZE_ALIGNMENT 4

#ifdef ENABLE_CLASSIC
#define HCI_ACL_PAYLOAD_SIZE (1691 + 4)
#else
#define HCI_ACL_PAYLOAD_SIZE (255 + 4)
#endif

// Eight devices plus one spare link: the device limit counts links still
// being set up, but a device that drops and reconnects at once can find its
// old link not yet freed, and the spare keeps that (and a Classic remote name
// request during a scan) from being refused at 8. Classic itself allows at
// most 7 active links per piconet; over that the controller refuses the
// connection, which ends like any failed connection.
#if BLUETEETH_MIC // and the box, and a voice link
#define MAX_NR_HCI_CONNECTIONS      11
#elif BLUETEETH_TV // and the box
#define MAX_NR_HCI_CONNECTIONS      10
#else
#define MAX_NR_HCI_CONNECTIONS      9
#endif
#define MAX_NR_GATT_CLIENTS         9
#if BLUETEETH_AUDIO // one set of headphones, and another being turned away (audio.c)
#if BLUETEETH_MIC
#define MAX_NR_L2CAP_SERVICES         7 // and RFCOMM, which the microphone's profile uses
#define MAX_NR_RFCOMM_MULTIPLEXERS    1
#define MAX_NR_RFCOMM_SERVICES        1
#define MAX_NR_RFCOMM_CHANNELS        1
#define MAX_NR_HFP_CONNECTIONS        1
#else
#define MAX_NR_L2CAP_SERVICES         6
#endif
#define MAX_NR_SERVICE_RECORD_ITEMS   4 // the node's own device ID, A2DP, AVRCP twice
#define MAX_NR_L2CAP_CHANNELS         27
#define MAX_NR_AVDTP_STREAM_ENDPOINTS 1
#define MAX_NR_AVDTP_CONNECTIONS      2
#define MAX_NR_AVRCP_CONNECTIONS      4
#else
#define MAX_NR_L2CAP_SERVICES       4
#define MAX_NR_SERVICE_RECORD_ITEMS 1  // the node's own device ID (hid_classic.c)
#define MAX_NR_L2CAP_CHANNELS       20 // HID Classic: control + interrupt per device, + SDP
#endif
#define MAX_NR_SM_LOOKUP_ENTRIES    8  // private addresses being resolved (room choosing)
#define MAX_NR_WHITELIST_ENTRIES    16
#define MAX_NR_LE_DEVICE_DB_ENTRIES 16
#define MAX_NR_HID_HOST_CONNECTIONS 9
#define MAX_NR_HIDS_HOSTS           9

// Fewer controller buffers than the CYW43 offers, so the shared SPI bus
// between the RP2 and the radio can't be overrun.
#define MAX_NR_CONTROLLER_ACL_BUFFERS 3
#define MAX_NR_CONTROLLER_SCO_PACKETS 3

#define ENABLE_HCI_CONTROLLER_TO_HOST_FLOW_CONTROL
#define HCI_HOST_ACL_PACKET_LEN (255 + 4)
#define HCI_HOST_ACL_PACKET_NUM 3
#define HCI_HOST_SCO_PACKET_LEN 120
#define HCI_HOST_SCO_PACKET_NUM 3

// Bonds: link keys and the LE device database, in flash via BTstack's TLV.
#define NVM_NUM_DEVICE_DB_ENTRIES 16
#define NVM_NUM_LINK_KEYS         16

// No malloc (standards §3.3), so the ATT database has a fixed size.
#define MAX_ATT_DB_SIZE 768

// =============================================================================
// Platform
// =============================================================================

#define HAVE_EMBEDDED_TIME_MS
#define HAVE_ASSERT
#define HCI_RESET_RESEND_TIMEOUT_MS 1000
#define ENABLE_SOFTWARE_AES128
#define ENABLE_MICRO_ECC_FOR_LE_SECURE_CONNECTIONS

#endif // BTSTACK_CONFIG_H
