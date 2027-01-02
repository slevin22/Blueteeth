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

#include "bond_text.h"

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

    // Each device's own choice for moving mid-session (§14, firmware 0.11.18).
    TUNNEL_TYPE_HANDOFF_OVERRIDES = 0x14, // service → node: count u8, (addr[6], choice u8)×count

    // Input reports in numbered batches (§22, firmware 0.14.0).
    TUNNEL_TYPE_INPUT_OFFER = 0x15, // service → node, over Wi-Fi: UDP port u16 (0 none)
    TUNNEL_TYPE_INPUT_BATCH = 0x16, // node → service: input_queue.h

    TUNNEL_TYPE_PING         = 0x20,
    TUNNEL_TYPE_PONG         = 0x21,
    TUNNEL_TYPE_LOG          = 0x22,
    TUNNEL_TYPE_ERROR        = 0x23,
    TUNNEL_TYPE_LINK_QUALITY = 0x24, // node → service: dev u8, rssi i8 dBm (§11)
    TUNNEL_TYPE_NODE_BOARD   = 0x25, // node → service: features u8, board name (§4.1)
    TUNNEL_TYPE_RADIO_STATS  = 0x26, // node → service: what its radio hears and carries (§11)
    TUNNEL_TYPE_RADIO_WATCH =
        0x27, // service → node: send RADIO_STATS for this many seconds, u8 (0 stop)
    TUNNEL_TYPE_SETUP_NETWORK_GET = 0x28, // service → node: no payload (§8)
    TUNNEL_TYPE_SETUP_NETWORK     = 0x29, // node → service: name and PASSWORD (never log)
    TUNNEL_TYPE_GET_REPORT        = 0x60,
    TUNNEL_TYPE_REPORT_REPLY      = 0x61,

    // Pairing from the window and bond sync (protocol/tunnel.md §12).
    TUNNEL_TYPE_SCAN_START    = 0x30, // service → node: seconds u8 (0 = default)
    TUNNEL_TYPE_SCAN_STOP     = 0x31, // service → node: no payload
    TUNNEL_TYPE_SCAN_RESULT   = 0x32, // node → service: tunnel_scan_result_t
    TUNNEL_TYPE_SCAN_DONE     = 0x33, // node → service: status u8 (TUNNEL_SCAN_DONE_*)
    TUNNEL_TYPE_PAIR          = 0x34, // service → node: tunnel_pair_t
    TUNNEL_TYPE_PAIR_PROGRESS = 0x35, // node → service: addr[6], step u8
    TUNNEL_TYPE_PAIR_PROMPT   = 0x36, // node → service: tunnel_pair_prompt_t
    TUNNEL_TYPE_PAIR_INPUT    = 0x37, // service → node: tunnel_pair_prompt_t
    TUNNEL_TYPE_PAIR_RESULT   = 0x38, // node → service: addr[6], status u8
    TUNNEL_TYPE_BOND_DELETE   = 0x39, // service → node: addr[6]
    TUNNEL_TYPE_BOND_DELETED  = 0x3A, // node → service: addr[6], status u8
    TUNNEL_TYPE_BONDS_GET     = 0x3B, // service → node: no payload
    TUNNEL_TYPE_BOND_RECORD   = 0x3C, // node → service: a bond record (KEYS: never log)
    TUNNEL_TYPE_BONDS_END     = 0x3D, // node → service: count u8
    TUNNEL_TYPE_BOND_PUSH     = 0x3E, // service → node: a bond record (KEYS: never log)
    TUNNEL_TYPE_BOND_PUSHED   = 0x3F, // node → service: addr[6], status u8

    // Choosing a room (protocol/tunnel.md §14).
    TUNNEL_TYPE_ARBITRATION    = 0x40, // service → node: mode u8 (TUNNEL_ARBITRATION_*)
    TUNNEL_TYPE_ADV_SEEN       = 0x41, // node → service: tunnel_adv_seen_t
    TUNNEL_TYPE_CONNECT        = 0x42, // service → node: tunnel_connect_t
    TUNNEL_TYPE_CONNECT_FAILED = 0x43, // node → service: addr_type, addr[6], status u8
    TUNNEL_TYPE_LINK_WEAK      = 0x44, // node → service: tunnel_link_signal_t
    TUNNEL_TYPE_HANDOFF        = 0x45, // node → service: tunnel_link_signal_t

    // The shared identity (protocol/tunnel.md §15).
    TUNNEL_TYPE_IDENTITY        = 0x46, // node → service: tunnel_identity_t (no keys)
    TUNNEL_TYPE_IDENTITY_GET    = 0x47, // service → node: no payload
    TUNNEL_TYPE_IDENTITY_RECORD = 0x48, // node → service: address, IR, ER (KEYS: never log)
    TUNNEL_TYPE_IDENTITY_PUSH   = 0x49, // service → node: address, IR, ER (KEYS: never log)
    TUNNEL_TYPE_IDENTITY_PUSHED = 0x4A, // node → service: status u8 (TUNNEL_IDENTITY_*)

    // Reconnect a device over Bluetooth (protocol/tunnel.md §16).
    TUNNEL_TYPE_DEV_DROP    = 0x4B, // service → node: addr[6]
    TUNNEL_TYPE_DEV_DROPPED = 0x4C, // node → service: addr[6], status u8 (TUNNEL_DEV_DROP_*)
    // Unknown devices: ask the owner (§17, firmware 0.11.10).
    TUNNEL_TYPE_UNKNOWN_DEVICE = 0x4D, // node → service: tunnel_unknown_device_t
    TUNNEL_TYPE_UNKNOWN_ANSWER = 0x4E, // service → node: addr[6], answer u8 (TUNNEL_UNKNOWN_*)
    // Network link setup, over USB only (gui-plan §7.1).
    TUNNEL_TYPE_NET_SETUP        = 0x70, // service → node: key[32], IPv4[4], port u16
    TUNNEL_TYPE_NET_SETUP_DONE   = 0x71, // node → service: status u8 (0 = stored)
    TUNNEL_TYPE_WIFI_SETUP       = 0x72, // service → node: ssid_len, ssid, pass_len, password
    TUNNEL_TYPE_WIFI_SETUP_DONE  = 0x73, // node → service: status u8 (0 = stored, joining)
    TUNNEL_TYPE_WIFI_STATUS      = 0x74, // node → service: see protocol/tunnel.md §8
    // Over Wi-Fi too (firmware 0.21.0, wifi_change.h).
    TUNNEL_TYPE_WIFI_CHANGE       = 0x2A, // service → node: id[4], flags, then as WIFI_SETUP
    TUNNEL_TYPE_WIFI_CHANGE_STATE = 0x2B, // node → service: id[4], state u8, why i8
    // Capture of connection steps (§11.1, firmware 0.21.3, bt_capture.h).
    TUNNEL_TYPE_CAPTURE_START = 0x2C, // service → node: seconds u16 (0 stop)
    TUNNEL_TYPE_CAPTURE_STEP  = 0x2D, // node → service: ago u16 ms, lost u8, kind u8, bytes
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

    // Node settings and actions (§13): a list of (key u8, len u8, value).
    TUNNEL_TYPE_NODE_SETTINGS = 0x7F,

    // Key slots (protocol/tunnel.md §20, firmware 0.12.0).
    TUNNEL_TYPE_SLOTS_GET    = 0x90, // service → node: no payload
    TUNNEL_TYPE_SLOTS        = 0x91, // node → service: link slot, 8 × 22 bytes
    TUNNEL_TYPE_SLOT_SET     = 0x92, // service → node: slot, link key, signing key (KEYS)
    TUNNEL_TYPE_SLOT_DISABLE = 0x93, // service → node: slot
    TUNNEL_TYPE_SLOT_RESULT  = 0x94, // node → service: slot, status, counter u32

    // Playing on a game console (protocol/tunnel.md §23, firmware 0.17.0).
    TUNNEL_TYPE_CONSOLE_INPUT     = 0xB0, // service → node: console_slots.h
    TUNNEL_TYPE_CONSOLE_INPUT_ACK = 0xB1, // node → service: taken u32, shown u32, when u32
    TUNNEL_TYPE_CONSOLE_OUTPUT    = 0xB2, // node → service: size of one, then 4 slots (0.18.0)
    TUNNEL_TYPE_CONSOLE_STATUS    = 0xB3, // node → service: tunnel_console_status_t
    // Waking a Switch 2 (§24, firmware 0.22.0, switch2_wake.h).
    TUNNEL_TYPE_SWITCH2_WAKE      = 0xB4, // service → node: controller[6], product u16, console[6]
    TUNNEL_TYPE_SWITCH2_WAKE_DONE = 0xB5, // node → service: status u8 (TUNNEL_WAKE_*)
    TUNNEL_TYPE_SWITCH2_HEARD     = 0xB6, // node → service: as SWITCH2_WAKE, then rssi i8

    // A Bluetooth controller (§27, firmware 0.26.0, pad_node.h).
    TUNNEL_TYPE_PAD_SET      = 0xB8, // service → node: action u8 (TUNNEL_PAD_*), for pair: seconds u16
    TUNNEL_TYPE_PAD_IDENTITY = 0xB9, // service → node: what it is (pad_hid.h)
    TUNNEL_TYPE_PAD_STATUS   = 0xBA, // node → service: state u8 (TUNNEL_PAD_STATE_*)
    TUNNEL_TYPE_PAD_REPORT   = 0xBB, // either: type u8, the report, its ID first
    TUNNEL_TYPE_PAD_ASK      = 0xBC, // node → service: type u8, id u8

    // Sound (§25).
    TUNNEL_TYPE_AUDIO_FORMAT = 0xC0, // node → service
    TUNNEL_TYPE_AUDIO_PLAY   = 0xC1, // service → node
    TUNNEL_TYPE_AUDIO_DATA   = 0xC2, // service → node
    TUNNEL_TYPE_AUDIO_VOLUME = 0xC3, // either: dev u8, volume u8
    TUNNEL_TYPE_AUDIO_STATUS = 0xC4, // node → service
    TUNNEL_TYPE_AUDIO_CALL   = 0xC5, // service → node: addr[6]
    TUNNEL_TYPE_AUDIO_MIC    = 0xC6, // either: dev u8, state u8 (TUNNEL_MIC_*), reason u8 (firmware 0.28.0)
    TUNNEL_TYPE_AUDIO_VOICE  = 0xC7, // either: dev u8, number u16, damaged u8, a frame (firmware 0.28.0)
    TUNNEL_TYPE_AUDIO_WATCH  = 0xCB, // service → node: count u8, each addr[6], name_len u8, name (audio_watch.h)
    TUNNEL_TYPE_AUDIO_HEARD  = 0xCC, // node → service: addr[6], rssi i8, taken u8 (firmware 0.29.0)

    // A TV box's remote (§26, firmware 0.25.0, tv_node.h).
    TUNNEL_TYPE_TV_SET    = 0xC8, // service → node: action u8 (TUNNEL_TV_*), then for pair: seconds u16, name
    TUNNEL_TYPE_TV_INPUT  = 0xC9, // service → node: report id u8, its bytes (tv_report.h)
    TUNNEL_TYPE_TV_STATUS = 0xCA, // node → service: state u8 (TUNNEL_TV_STATE_*), leds u8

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
    TUNNEL_MAX_SERIAL   = 32, // NODE_BOARD's serial number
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

// §12 statuses and kinds.
enum {
    TUNNEL_SCAN_DONE_TIME_UP = 0,
    TUNNEL_SCAN_DONE_STOPPED = 1,
    TUNNEL_SCAN_DONE_RADIO_OFF = 2,
    TUNNEL_SCAN_DONE_PAIRING = 3,

    TUNNEL_SCAN_DEFAULT_SECONDS = 20,
    TUNNEL_SCAN_MAX_SECONDS     = 60,

    TUNNEL_SCAN_FLAG_PAIRED       = 0x01, // already paired on this node
    TUNNEL_SCAN_FLAG_PAIRING_MODE = 0x02, // advertising as discoverable

    TUNNEL_RSSI_UNKNOWN = 127,

    TUNNEL_PAIR_STEP_CONNECTING = 1,
    TUNNEL_PAIR_STEP_PAIRING    = 2,
    TUNNEL_PAIR_STEP_READING    = 3,
    TUNNEL_PAIR_STEP_CONNECTED  = 4,

    TUNNEL_PROMPT_SHOW_PASSKEY  = 1, // PAIR_PROMPT: type this passkey on the device
    TUNNEL_PROMPT_CONFIRM       = 2, // PAIR_PROMPT: confirm this number
    TUNNEL_PROMPT_ENTER_PASSKEY = 3, // PAIR_PROMPT: enter the device's passkey

    TUNNEL_INPUT_ACCEPT  = 1, // PAIR_INPUT
    TUNNEL_INPUT_REJECT  = 2,
    TUNNEL_INPUT_PASSKEY = 3,

    TUNNEL_PAIR_OK         = 0,
    TUNNEL_PAIR_NOT_FOUND  = 1,
    TUNNEL_PAIR_TIMED_OUT  = 2,
    TUNNEL_PAIR_REFUSED    = 3,
    TUNNEL_PAIR_BUSY       = 4,
    TUNNEL_PAIR_RADIO_OFF  = 5,
    TUNNEL_PAIR_CANCELLED  = 6,
    TUNNEL_PAIR_TABLE_FULL = 7,

    TUNNEL_BOND_DELETED_OK  = 0,
    TUNNEL_BOND_NOT_PAIRED  = 1,

    TUNNEL_BOND_PUSH_STORED    = 0,
    TUNNEL_BOND_PUSH_FULL      = 1,
    TUNNEL_BOND_PUSH_MALFORMED = 2,
    TUNNEL_BOND_PUSH_PAIRING   = 3, // that device is being paired, or was just now: not stored

    // BOND_RECORD payload sizes (§12): the common 8-byte head, then the keys.
    TUNNEL_BOND_CLASSIC_LEN = 25,
    TUNNEL_BOND_LE_LEN      = 54,

    TUNNEL_PAIR_LEN         = 8,
    TUNNEL_PAIR_PROMPT_LEN  = 11,
    TUNNEL_ADDRESS_STATUS_LEN = 7,
    TUNNEL_SCAN_RESULT_FIXED  = 16, // everything but the name
};

// §14 modes, kinds and statuses.
enum {
    TUNNEL_ARBITRATION_NODE    = 0, // first come (also without the service)
    TUNNEL_ARBITRATION_SERVICE = 1, // LE: report ADV_SEEN, connect on CONNECT

    TUNNEL_ADV_UNDIRECTED = 0,
    TUNNEL_ADV_DIRECTED   = 1, // directed to this node's (shared) address
    TUNNEL_ADV_SWITCH2    = 2, // a Switch 2 controller's wake-up

    TUNNEL_ADV_FLAG_BONDED = 0x01, // bonded (or a claimed Switch 2) on this node

    TUNNEL_CONNECT_TIMED_OUT  = 1, // stopped advertising
    TUNNEL_CONNECT_FULL       = 2, // table full / over the device limit
    TUNNEL_CONNECT_RADIO_OFF  = 3,
    TUNNEL_CONNECT_NOT_BONDED = 4,
    TUNNEL_CONNECT_PAIRING    = 5, // busy pairing

    TUNNEL_ARBITRATION_LEN    = 1,
    TUNNEL_ADV_SEEN_LEN       = 10,
    TUNNEL_CONNECT_LEN        = 7,
    TUNNEL_CONNECT_FAILED_LEN = 8,
    TUNNEL_LINK_SIGNAL_LEN    = 9,

    // HANDOFF_OVERRIDES (firmware 0.11.18): at most one entry per bond a
    // node can hold (16 LE and 16 Classic, btstack_config.h).
    TUNNEL_MAX_HANDOFF_OVERRIDES = 32,
    TUNNEL_HANDOFF_OVERRIDE_LEN  = 7,
};

// §13 key 0x02, the status light (Quiet: firmware 0.11.18).
enum {
    TUNNEL_LIGHT_OFF   = 0,
    TUNNEL_LIGHT_ON    = 1,
    TUNNEL_LIGHT_QUIET = 2, // off, with a short blink every few seconds
};

// §15 flags, statuses and sizes.
enum {
    TUNNEL_IDENTITY_FLAG_IMPORTED   = 0x01, // a shared identity is stored (not the factory one)
    TUNNEL_IDENTITY_FLAG_KEYS_READY = 0x02, // IR and ER are stored

    TUNNEL_IDENTITY_APPLIED    = 0, // IDENTITY_PUSHED: stored and in use
    TUNNEL_IDENTITY_STORED     = 1, // stored; applies when Bluetooth is switched on
    TUNNEL_IDENTITY_MALFORMED  = 2,
    TUNNEL_IDENTITY_PAIRING    = 3, // busy pairing: nothing stored

    TUNNEL_IDENTITY_LEN        = 14,
    TUNNEL_IDENTITY_RECORD_LEN = 38,
};

// §17 answers, values and sizes.
enum {
    TUNNEL_UNKNOWN_REFUSE = 0, // UNKNOWN_ANSWER
    TUNNEL_UNKNOWN_ALLOW  = 1,

    TUNNEL_UNKNOWN_DEVICES_REFUSE = 0, // key 0x0A
    TUNNEL_UNKNOWN_DEVICES_ASK    = 1,

    TUNNEL_UNKNOWN_HOLD_SECONDS  = 20, // how long a node waits for the answer
    TUNNEL_UNKNOWN_DEVICE_FIXED  = 15, // everything but the name
    TUNNEL_UNKNOWN_ANSWER_LEN    = 7,
};

// §24 statuses and sizes.
enum {
    TUNNEL_WAKE_SENT      = 0,
    TUNNEL_WAKE_RADIO_OFF = 1,
    TUNNEL_WAKE_BUSY      = 2,
    TUNNEL_WAKE_REFUSED   = 3, // by the radio

    TUNNEL_SWITCH2_WAKE_LEN  = 14,
    TUNNEL_SWITCH2_HEARD_LEN = 15,
};

// SWITCH2_WAKE: the controller to send as, and the console to wake.
typedef struct {
    uint8_t  address[TUNNEL_ADDRESS_LEN];
    uint16_t product_id;
    uint8_t  host[TUNNEL_ADDRESS_LEN];
} tunnel_switch2_wake_t;

// §25, sound.
enum {
    TUNNEL_PAIR_AUDIO = 0x01, // PAIR's flag: it plays sound

    TUNNEL_AUDIO_FORMAT_LEN = 13,
    TUNNEL_AUDIO_PLAY_LEN   = 4,
    TUNNEL_AUDIO_DATA_FIXED = 4, // everything but the frames
    TUNNEL_AUDIO_VOLUME_LEN = 2,
    TUNNEL_AUDIO_STATUS_LEN = 10,
    TUNNEL_AUDIO_MIC_LEN    = 3,
    TUNNEL_AUDIO_HEARD_LEN  = 8,
    TUNNEL_AUDIO_VOICE_HEAD = 4,  // everything but the frame
    TUNNEL_AUDIO_VOICE_LEN  = 60, // the frame: 7.5 ms of mSBC as the voice link has it

    TUNNEL_AUDIO_MAX_FRAMES = 15, // A2DP counts them in four bits
    TUNNEL_AUDIO_MAX_VOLUME = 127,
    TUNNEL_AUDIO_NO_VOLUME  = 0xFF,
};

// AUDIO_MIC: how the microphone is (the service sends the first two), and why
// it can't be opened.
enum {
    TUNNEL_MIC_CLOSED  = 0,
    TUNNEL_MIC_OPENING = 1,
    TUNNEL_MIC_OPEN    = 2,
    TUNNEL_MIC_REFUSED = 3,

    TUNNEL_MIC_RADIO     = 1, // the radio's patch doesn't fit it
    TUNNEL_MIC_NO_ANSWER = 2, // the headphones don't open one
    TUNNEL_MIC_NARROW    = 3, // ...only in the older, worse quality
    TUNNEL_MIC_LOST      = 4, // it ended by itself, or went silent
};

// AUDIO_FORMAT.
typedef struct {
    uint8_t  dev;
    uint8_t  codec; // 0 SBC
    uint16_t rate;
    uint8_t  channels; // 0 mono, 1 dual, 2 stereo, 3 joint stereo
    uint8_t  blocks;
    uint8_t  subbands;
    uint8_t  allocation; // 0 loudness, 1 SNR
    uint8_t  bitpool_min;
    uint8_t  bitpool_max;
    uint16_t max_payload;
    uint8_t  volume; // TUNNEL_AUDIO_NO_VOLUME: not known
} tunnel_audio_format_t;

// AUDIO_DATA.
typedef struct {
    uint8_t        dev;
    uint16_t       number;
    uint8_t        frames;
    uint16_t       length;
    const uint8_t *data;
} tunnel_audio_data_t;

// AUDIO_STATUS.
typedef struct {
    uint8_t  dev;
    uint8_t  state; // audio_queue_state_t
    uint16_t waiting_ms;
    uint16_t missing;
    uint16_t late;
    uint16_t empty;
} tunnel_audio_status_t;

// §13 setting keys.
enum {
    TUNNEL_SETTING_MAX_DEVICES = 0x01, // u8, 1–8
    TUNNEL_SETTING_STATUS_LIGHT = 0x02, // u8, TUNNEL_LIGHT_* (default on)
    TUNNEL_SETTING_TX_POWER    = 0x03, // i8 dBm (not supported on the CYW43439: never listed)
    // Choosing a room (§14).
    TUNNEL_SETTING_WEAK_BELOW    = 0x04, // i8 dBm, 0 = never drop (default -85)
    TUNNEL_SETTING_REFUSE_FOR    = 0x05, // u8 seconds (default 10)
    TUNNEL_SETTING_HANDOFF_BELOW = 0x06, // i8 dBm, 0 = off (the default)
    TUNNEL_SETTING_HANDOFF_FOR   = 0x07, // u8 seconds (default 3)
    TUNNEL_SETTING_HANDOFF_COOL  = 0x08, // u8 seconds (default 30)
    TUNNEL_SETTING_HANDOFF_KINDS = 0x0E, // u8 bits: mouse, keyboard, controller, other (0x0F)
    // Pairing (§17).
    TUNNEL_SETTING_BOOTSEL_PAIRING = 0x09, // u8, 0 off, 1 on (default)
    TUNNEL_SETTING_UNKNOWN_DEVICES = 0x0A, // u8, TUNNEL_UNKNOWN_DEVICES_* (default refuse)
    // Finding the service by its beacon (§18).
    TUNNEL_SETTING_FIND_SERVICE = 0x0B, // u8, 0 off, 1 on (default)
    // The node's own page (§13, firmware 0.11.15).
    TUNNEL_SETTING_STATUS_PAGE = 0x0C, // u8, 0 off (default), 1 on
    TUNNEL_SETTING_ROOM_NAME   = 0x0D, // UTF-8, 0–32 bytes, no NUL (default empty)
    // The status light fitted (§13, Pico firmware 0.13.0): kind, three GPIOs,
    // flags (light_plan.h); and a fitted light's brightness, % (5–100).
    TUNNEL_SETTING_LIGHT_FITTED = 0x0F,
    TUNNEL_SETTING_LIGHT_LEVEL  = 0x10,
    // Bluetooth off after this long without a server (§13, firmware 0.14.0):
    // u16 LE seconds, 5-3600; 0 never.
    TUNNEL_SETTING_REST_AFTER = 0x11,
    // What the USB port is for (§13, firmware 0.17.0): TUNNEL_USB_PORT_*.
    TUNNEL_SETTING_USB_PORT = 0x12,
    // What a console's controllers are (§13, firmware 0.20.0): console_kinds.h.
    TUNNEL_SETTING_CONSOLE_KINDS = 0x13,
    TUNNEL_MAX_ROOM_NAME    = 32,
    TUNNEL_ACTION_FIRST     = 0x80, // keys from here on are actions, not stored
    TUNNEL_ACTION_IDENTIFY  = 0x80, // u8 seconds, 1–30
    TUNNEL_ACTION_RESTART   = 0x81, // no value
};

// NODE_BOARD features (protocol/tunnel.md §4.1).
enum {
    TUNNEL_BOARD_UPDATES = 0x01, // takes firmware updates over the tunnel (§9)
    TUNNEL_BOARD_CONSOLE = 0x02, // its USB port can be controllers for a console (§23)
    TUNNEL_BOARD_AUDIO   = 0x04, // plays sound on Bluetooth headphones (§25)
    TUNNEL_BOARD_TV      = 0x08, // can be a TV box's remote (§26)
    TUNNEL_BOARD_PAD     = 0x10, // can be a Bluetooth controller (§27)
    TUNNEL_BOARD_MIC     = 0x20, // opens the microphone of headphones (§25)
};

// TV_SET and TV_STATUS.
enum {
    TUNNEL_TV_PAIR   = 1,
    TUNNEL_TV_STOP   = 2,
    TUNNEL_TV_FORGET = 3,

    TUNNEL_TV_MIN_SECONDS = 10,
    TUNNEL_TV_MAX_SECONDS = 600,
    TUNNEL_TV_MAX_NAME    = 20, // what fits beside the rest in a scan response

    TUNNEL_TV_STATE_NONE      = 0,
    TUNNEL_TV_STATE_PAIRING   = 1,
    TUNNEL_TV_STATE_AWAY      = 2,
    TUNNEL_TV_STATE_CONNECTED = 3,
    TUNNEL_TV_STATE_READY     = 4,
};

// PAD_SET and PAD_STATUS.
enum {
    TUNNEL_PAD_PAIR   = 1,
    TUNNEL_PAD_STOP   = 2,
    TUNNEL_PAD_FORGET = 3,
    TUNNEL_PAD_CALL   = 4,
    TUNNEL_PAD_LEAVE  = 5,

    TUNNEL_PAD_STATE_UNKNOWN   = 0, // it hasn't been told what it is
    TUNNEL_PAD_STATE_NONE      = 1,
    TUNNEL_PAD_STATE_PAIRING   = 2,
    TUNNEL_PAD_STATE_AWAY      = 3,
    TUNNEL_PAD_STATE_CONNECTED = 4,
};

// Setting 0x12.
enum {
    TUNNEL_USB_PORT_COMPUTER = 0, // the default
    TUNNEL_USB_PORT_CONSOLE  = 1,
    // The port is a computer's; the node is a Bluetooth controller (§27, firmware 0.26.0).
    TUNNEL_USB_PORT_BLUETOOTH = 2,
};

enum {
    TUNNEL_CONSOLE_ACK_SIZE    = 12,
    TUNNEL_CONSOLE_STATUS_SIZE = 2,

    // CONSOLE_OUTPUT (§23.4), for each slot: rumble, player lights, motors.
    TUNNEL_CONSOLE_OUTPUT_SLOT = 11,
};

// =============================================================================
// Types
// =============================================================================

// CONSOLE_STATUS (§23.3).
typedef struct {
    bool    attached; // a console (or computer) has taken the controllers
    bool    asleep;   // ...and suspended the port
    uint8_t asked;    // the controllers it asks for input, bit 0 the first
} tunnel_console_status_t;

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

// SCAN_RESULT (§12).
typedef struct {
    uint8_t     transport;
    uint8_t     address_type;
    uint8_t     address[TUNNEL_ADDRESS_LEN];
    int8_t      rssi;            // TUNNEL_RSSI_UNKNOWN if not known
    uint32_t    class_of_device; // u24 on the wire; 0 for LE
    uint16_t    appearance;      // 0 if none (and for Classic)
    uint8_t     flags;           // TUNNEL_SCAN_FLAG_*
    uint8_t     name_length;     // at most TUNNEL_MAX_NAME
    const char *name;            // UTF-8, not NUL-terminated
} tunnel_scan_result_t;

// UNKNOWN_DEVICE (§17): a device that isn't paired here wants to connect.
typedef struct {
    uint8_t     transport;
    uint8_t     address_type;
    uint8_t     address[TUNNEL_ADDRESS_LEN];
    uint32_t    class_of_device; // u24 on the wire; 0 if not known (and for LE)
    uint16_t    appearance;      // 0 if none (and for Classic)
    uint8_t     seconds;         // how long the node waits for UNKNOWN_ANSWER
    uint8_t     name_length;     // at most TUNNEL_MAX_NAME
    const char *name;            // UTF-8, not NUL-terminated
} tunnel_unknown_device_t;

// PAIR (§12).
typedef struct {
    uint8_t transport;
    uint8_t address_type;
    uint8_t address[TUNNEL_ADDRESS_LEN];
    bool    audio; // it plays sound (§25)
} tunnel_pair_t;

// PAIR_PROMPT and PAIR_INPUT share a layout (§12).
typedef struct {
    uint8_t  address[TUNNEL_ADDRESS_LEN];
    uint8_t  kind;
    uint32_t passkey;
} tunnel_pair_prompt_t;

// ADV_SEEN (§14).
typedef struct {
    uint8_t address_type;
    uint8_t address[TUNNEL_ADDRESS_LEN]; // the identity address of an LE bond
    int8_t  rssi;
    uint8_t kind;  // TUNNEL_ADV_*
    uint8_t flags; // TUNNEL_ADV_FLAG_*
} tunnel_adv_seen_t;

// CONNECT (§14), and the address part of CONNECT_FAILED.
typedef struct {
    uint8_t address_type;
    uint8_t address[TUNNEL_ADDRESS_LEN];
} tunnel_connect_t;

// LINK_WEAK and HANDOFF share a layout (§14).
typedef struct {
    uint8_t transport;
    uint8_t address[TUNNEL_ADDRESS_LEN];
    int8_t  rssi;    // average, dBm
    uint8_t seconds; // refused for / cooldown
} tunnel_link_signal_t;

// One HANDOFF_OVERRIDES entry (§14): a device and its own choice
// (HID_KIND_ALWAYS or _NEVER; other values follow its kind's switch).
typedef struct {
    uint8_t address[TUNNEL_ADDRESS_LEN];
    uint8_t choice;
} tunnel_handoff_override_t;

// IDENTITY (§15).
typedef struct {
    uint8_t active[TUNNEL_ADDRESS_LEN];  // the address Bluetooth uses when on
    uint8_t factory[TUNNEL_ADDRESS_LEN]; // the board's own address
    uint8_t flags;                       // TUNNEL_IDENTITY_FLAG_*
    uint8_t bonds;                       // Classic and LE bonds
} tunnel_identity_t;

// Reads a NODE_SETTINGS list (§13) one entry at a time.
typedef struct {
    const uint8_t *payload;
    size_t         length;
    size_t         at;
} tunnel_settings_reader_t;

// =============================================================================
// Public API: node to service
// =============================================================================

size_t tunnel_hello_encode(const tunnel_hello_t *hello, uint8_t *out, size_t out_size);
size_t tunnel_console_status_encode(const tunnel_console_status_t *status, uint8_t *out,
                                    size_t size);

// NODE_BOARD: features (TUNNEL_BOARD_*), then the SDK's board name
// (PICO_BOARD) as name_len u8 + name, then (firmware 0.11.26) the node's
// serial number as serial_len u8 + serial, unless `serial` is NULL. 0 if it
// doesn't fit.
size_t tunnel_node_board_encode(uint8_t features, const char *board, const char *serial,
                                uint8_t *out, size_t out_size);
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
// Names over TUNNEL_MAX_NAME are refused (0); the caller cuts them first.
size_t tunnel_scan_result_encode(const tunnel_scan_result_t *result, uint8_t *out,
                                 size_t out_size);
size_t tunnel_pair_prompt_encode(const tunnel_pair_prompt_t *prompt, uint8_t *out,
                                 size_t out_size);
// PAIR_PROGRESS, PAIR_RESULT, BOND_DELETED and BOND_PUSHED: addr[6], u8.
size_t tunnel_address_status_encode(const uint8_t address[TUNNEL_ADDRESS_LEN], uint8_t status,
                                    uint8_t *out, size_t out_size);

// Names over TUNNEL_MAX_NAME are refused (0); the caller cuts them first.
size_t tunnel_unknown_device_encode(const tunnel_unknown_device_t *device, uint8_t *out,
                                    size_t out_size);

// Sound (§25).
size_t tunnel_audio_format_encode(const tunnel_audio_format_t *format, uint8_t *out,
                                  size_t out_size);
size_t tunnel_audio_status_encode(const tunnel_audio_status_t *status, uint8_t *out,
                                  size_t out_size);

// Choosing a room (§14).
size_t tunnel_adv_seen_encode(const tunnel_adv_seen_t *seen, uint8_t *out, size_t out_size);
size_t tunnel_connect_failed_encode(const tunnel_connect_t *device, uint8_t status, uint8_t *out,
                                    size_t out_size);
// LINK_WEAK and HANDOFF.
size_t tunnel_link_signal_encode(const tunnel_link_signal_t *signal, uint8_t *out,
                                 size_t out_size);

// =============================================================================
// Public API: service to node
// =============================================================================

// ARBITRATION: false if short or the mode isn't one of TUNNEL_ARBITRATION_*.
bool tunnel_arbitration_decode(const uint8_t *payload, size_t length, uint8_t *mode);
bool tunnel_connect_decode(const uint8_t *payload, size_t length, tunnel_connect_t *device);
// HANDOFF_OVERRIDES: fills `entries` (TUNNEL_MAX_HANDOFF_OVERRIDES of room)
// and `count`. False, with nothing filled, if there's no count, the count is
// over TUNNEL_MAX_HANDOFF_OVERRIDES or the entries are cut short.
bool tunnel_handoff_overrides_decode(const uint8_t *payload, size_t length,
                                     tunnel_handoff_override_t *entries, uint8_t *count);
// The same, for tests and the service's side of the vectors: 0 if it won't fit.
size_t tunnel_handoff_overrides_encode(const tunnel_handoff_override_t *entries, uint8_t count,
                                       uint8_t *out, size_t out_size);

bool tunnel_output_report_decode(const uint8_t *payload, size_t length,
                                 tunnel_output_report_t *report);
bool tunnel_get_report_decode(const uint8_t *payload, size_t length, tunnel_get_report_t *request);
// PAIR: false if short or the transport isn't Classic or LE.
bool tunnel_pair_decode(const uint8_t *payload, size_t length, tunnel_pair_t *pair);
bool tunnel_pair_input_decode(const uint8_t *payload, size_t length, tunnel_pair_prompt_t *input);
// AUDIO_PLAY and AUDIO_DATA; the latter false unless its frames are 1 to
// TUNNEL_AUDIO_MAX_FRAMES, of one length.
bool tunnel_audio_play_decode(const uint8_t *payload, size_t length, uint8_t *dev, bool *playing,
                              uint16_t *keep_ms);
bool tunnel_audio_data_decode(const uint8_t *payload, size_t length, tunnel_audio_data_t *data);
// UNKNOWN_ANSWER: false if short or the answer isn't TUNNEL_UNKNOWN_*.
bool tunnel_unknown_answer_decode(const uint8_t *payload, size_t length,
                                  uint8_t address[TUNNEL_ADDRESS_LEN], uint8_t *answer);
// BOND_DELETE: the address.
bool tunnel_address_decode(const uint8_t *payload, size_t length,
                           uint8_t address[TUNNEL_ADDRESS_LEN]);

// =============================================================================
// Public API: bond records (BOND_RECORD and BOND_PUSH, §12)
// =============================================================================

/*
 * Classic and LE records only (an identity record gives 0). The output holds
 * keys: the caller wipes it after use, and nobody logs it.
 */
size_t tunnel_bond_record_encode(const bond_record_t *record, uint8_t *out, size_t out_size);

/*
 * False for a payload that is short, has an unknown transport, or has a field
 * out of range (the same ranges bond_text_parse checks). The payload comes
 * from the network: every field is checked.
 */
bool tunnel_bond_record_decode(const uint8_t *payload, size_t length, bond_record_t *record);

// =============================================================================
// Public API: the shared identity (§15)
// =============================================================================

size_t tunnel_identity_encode(const tunnel_identity_t *identity, uint8_t *out, size_t out_size);

// IDENTITY_RECORD (and IDENTITY_PUSH's payload). The output holds keys: the
// caller wipes it after use, and nobody logs it.
size_t tunnel_identity_record_encode(const bond_identity_t *identity, uint8_t *out,
                                     size_t out_size);

// False for a short payload or an all-zero address.
bool tunnel_identity_record_decode(const uint8_t *payload, size_t length,
                                   bond_identity_t *identity);

// =============================================================================
// Public API: NODE_SETTINGS lists (§13)
// =============================================================================

// Whether every (key, len, value) entry is complete.
bool tunnel_settings_valid(const uint8_t *payload, size_t length);

void tunnel_settings_start(tunnel_settings_reader_t *reader, const uint8_t *payload,
                           size_t length);

// The next entry; false at the end (or at a cut-off entry).
bool tunnel_settings_next(tunnel_settings_reader_t *reader, uint8_t *key, uint8_t *value_length,
                          const uint8_t **value);

// Appends one entry at `*used`. False (nothing written) if it doesn't fit.
bool tunnel_settings_put(uint8_t *out, size_t out_size, size_t *used, uint8_t key,
                         const uint8_t *value, uint8_t value_length);

// =============================================================================
// Public API: either way
// =============================================================================

size_t tunnel_ping_encode(const tunnel_ping_t *ping, uint8_t *out, size_t out_size);
size_t tunnel_pong_encode(const tunnel_ping_t *pong, uint8_t *out, size_t out_size);
size_t tunnel_error_encode(const tunnel_error_t *error, uint8_t *out, size_t out_size);
bool   tunnel_ping_decode(const uint8_t *payload, size_t length, tunnel_ping_t *ping);
bool   tunnel_pong_decode(const uint8_t *payload, size_t length, tunnel_ping_t *pong);
bool   tunnel_error_decode(const uint8_t *payload, size_t length, tunnel_error_t *error);

// DEV_DROPPED status.
#define TUNNEL_DEV_DROP_OK            0 // the link is dropped; the pairing is kept
#define TUNNEL_DEV_DROP_NOT_CONNECTED 1 // no link to that device on this node

#endif
