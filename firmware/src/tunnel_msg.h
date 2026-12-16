/*
 * Tunnel message payloads (protocol/tunnel.md §4): the node builds the ones
 * it sends and reads the ones it receives.
 *
 * Encoders write a payload into `out` and return its length, or 0 if it
 * doesn't fit (or, for DEV_CONNECTED, would break a limit). Decoders return
 * false for a payload shorter than its layout; longer payloads are fine
 * (later versions may add fields). Pointers in decoded structs point into the
 * payload.
 *
 * Pure module: tested on the host against protocol/vectors.txt.
 */

#ifndef TUNNEL_MSG_H
#define TUNNEL_MSG_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    TUNNEL_PROTOCOL_VERSION = 1,

    TUNNEL_TYPE_HELLO            = 0x01,
    TUNNEL_TYPE_SYNC             = 0x02,
    TUNNEL_TYPE_DEV_CONNECTED    = 0x10,
    TUNNEL_TYPE_DEV_DISCONNECTED = 0x11,
    TUNNEL_TYPE_INPUT_REPORT     = 0x12,
    TUNNEL_TYPE_OUTPUT_REPORT    = 0x13,
    TUNNEL_TYPE_PING             = 0x20,
    TUNNEL_TYPE_PONG             = 0x21,
    TUNNEL_TYPE_LOG              = 0x22,
    TUNNEL_TYPE_ERROR            = 0x23,
    TUNNEL_TYPE_LINK_QUALITY = 0x24, // node → service: dev u8, rssi i8 dBm (§11)
    TUNNEL_TYPE_GET_REPORT       = 0x60,
    TUNNEL_TYPE_REPORT_REPLY     = 0x61,
    // Network link setup, over USB only (gui-plan §7.1).
    TUNNEL_TYPE_NET_SETUP        = 0x70, // service → node: key[32], IPv4[4], port u16
    TUNNEL_TYPE_NET_SETUP_DONE   = 0x71, // node → service: status u8 (0 = stored)
    TUNNEL_TYPE_WIFI_SETUP       = 0x72, // service → node: ssid_len, ssid, pass_len, password
    TUNNEL_TYPE_WIFI_SETUP_DONE  = 0x73, // node → service: status u8 (0 = stored, joining)
    TUNNEL_TYPE_WIFI_STATUS      = 0x74, // node → service: see protocol/tunnel.md §8
    TUNNEL_TYPE_WIFI_SCAN        = 0x75, // service → node: no payload
    TUNNEL_TYPE_WIFI_SCAN_RESULT = 0x76, // node → service: see protocol/tunnel.md §8

    // Firmware updates (docs/ota.md, protocol/tunnel.md §9).
    TUNNEL_TYPE_UPDATE_BEGIN = 0x77, // service → node: size u32, sha256[32], version u8×3
    TUNNEL_TYPE_UPDATE_READY = 0x78, // node → service: status u8, chunk u16
    TUNNEL_TYPE_UPDATE_DATA  = 0x79, // service → node: offset u32, data
    TUNNEL_TYPE_UPDATE_ACK   = 0x7A, // node → service: next offset u32, status u8
    TUNNEL_TYPE_UPDATE_END   = 0x7B, // service → node: no payload
    TUNNEL_TYPE_UPDATE_DONE  = 0x7C, // node → service: status u8

    // Bluetooth on or off for this node (the Nodes page's switch, §10).
    TUNNEL_TYPE_BLUETOOTH_SET   = 0x7D, // service → node: enabled u8 (0 or 1)
    TUNNEL_TYPE_BLUETOOTH_STATE = 0x7E, // node → service: enabled u8, after SYNC and on change

    TUNNEL_TRANSPORT_CLASSIC = 1,
    TUNNEL_TRANSPORT_LE      = 2,

    TUNNEL_ID_SOURCE_UNKNOWN = 0,
    TUNNEL_ID_SOURCE_SIG     = 1,
    TUNNEL_ID_SOURCE_USB     = 2,

    TUNNEL_REPORT_INPUT   = 1, // GET_REPORT only
    TUNNEL_REPORT_OUTPUT  = 2,
    TUNNEL_REPORT_FEATURE = 3,

    TUNNEL_LOG_ERROR   = 1,
    TUNNEL_LOG_WARNING = 2,
    TUNNEL_LOG_INFO    = 3,
    TUNNEL_LOG_DEBUG   = 4,

    TUNNEL_ERROR_UNKNOWN_TYPE   = 1,
    TUNNEL_ERROR_TOO_SHORT      = 2,
    TUNNEL_ERROR_NO_DEVICE      = 3,
    TUNNEL_ERROR_REPORT_REFUSED = 4,

    TUNNEL_MAX_NAME     = 64,
    TUNNEL_MAX_LOG_TEXT = 200,
    TUNNEL_ADDRESS_LEN  = 6,
};

// REPORT_REPLY statuses (§4.2).
enum {
    TUNNEL_REPLY_OK          = 0,
    TUNNEL_REPLY_REFUSED     = 1,
    TUNNEL_REPLY_BUSY        = 2,
    TUNNEL_REPLY_NO_SUCH     = 3,
    TUNNEL_REPLY_TIMED_OUT   = 4,
    TUNNEL_REPLY_SEND_FAILED = 5,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    uint16_t protocol_version;
    uint8_t  firmware_major;
    uint8_t  firmware_minor;
    uint8_t  firmware_patch;
    uint8_t  max_devices;
    uint16_t max_payload;
} tunnel_hello_t;

typedef struct {
    uint8_t        dev;
    uint8_t        transport;
    uint8_t        address_type;
    uint8_t        address[TUNNEL_ADDRESS_LEN]; // most significant byte first
    uint8_t        id_source;
    uint16_t       vendor_id;
    uint16_t       product_id;
    uint16_t       version;
    uint8_t        name_length;
    const char    *name; // UTF-8, not NUL-terminated
    uint16_t       descriptor_length;
    const uint8_t *descriptor;
} tunnel_dev_connected_t;

typedef struct {
    uint8_t dev;
    uint8_t reason;
} tunnel_dev_disconnected_t;

typedef struct {
    uint8_t        dev;
    uint16_t       length;
    const uint8_t *report;
} tunnel_input_report_t;

typedef struct {
    uint8_t        dev;
    uint8_t        report_type;
    uint16_t       length;
    const uint8_t *report;
} tunnel_output_report_t;

// GET_REPORT (§4.2).
typedef struct {
    uint8_t  dev;
    uint8_t  report_type; // TUNNEL_REPORT_*
    uint8_t  report_id;   // 0 if the device doesn't use IDs
    uint16_t request;
} tunnel_get_report_t;

// REPORT_REPLY (§4.2). `report` is sent only when status is OK.
typedef struct {
    uint8_t        dev;
    uint16_t       request;
    uint8_t        status; // TUNNEL_REPLY_*
    uint8_t        report_type;
    uint16_t       length;
    const uint8_t *report;
} tunnel_report_reply_t;

typedef struct {
    uint32_t cookie;
    uint32_t ping_time; // PONG only
} tunnel_ping_t;

typedef struct {
    uint8_t     level;
    uint16_t    length;
    const char *text;
} tunnel_log_t;

typedef struct {
    uint8_t  code;
    uint8_t  frame_type;
    uint16_t frame_seq;
} tunnel_error_t;

// =============================================================================
// Public API: node to service
// =============================================================================

size_t tunnel_hello_encode(const tunnel_hello_t *hello, uint8_t *out, size_t out_size);
size_t tunnel_dev_connected_encode(const tunnel_dev_connected_t *dev, uint8_t *out,
                                   size_t out_size);
size_t tunnel_dev_disconnected_encode(const tunnel_dev_disconnected_t *dev, uint8_t *out,
                                      size_t out_size);
size_t tunnel_input_report_encode(const tunnel_input_report_t *report, uint8_t *out,
                                  size_t out_size);
// Text longer than TUNNEL_MAX_LOG_TEXT is cut short.
size_t tunnel_log_encode(const tunnel_log_t *log, uint8_t *out, size_t out_size);
size_t tunnel_report_reply_encode(const tunnel_report_reply_t *reply, uint8_t *out,
                                  size_t out_size);

// =============================================================================
// Public API: service to node
// =============================================================================

bool tunnel_output_report_decode(const uint8_t *payload, size_t length,
                                 tunnel_output_report_t *report);
bool tunnel_get_report_decode(const uint8_t *payload, size_t length, tunnel_get_report_t *request);

// =============================================================================
// Public API: either way
// =============================================================================

size_t tunnel_ping_encode(const tunnel_ping_t *ping, uint8_t *out, size_t out_size);
size_t tunnel_pong_encode(const tunnel_ping_t *pong, uint8_t *out, size_t out_size);
size_t tunnel_error_encode(const tunnel_error_t *error, uint8_t *out, size_t out_size);
bool   tunnel_ping_decode(const uint8_t *payload, size_t length, tunnel_ping_t *ping);
bool   tunnel_pong_decode(const uint8_t *payload, size_t length, tunnel_ping_t *pong);
bool   tunnel_error_decode(const uint8_t *payload, size_t length, tunnel_error_t *error);

#endif
