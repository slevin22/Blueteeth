//! Tunnel message payloads (protocol/tunnel.md §4).
//!
//! [`Message::decode`] turns a received frame's type and payload into a
//! [`Message`]; [`Message::encode`] goes the other way. Payloads longer than
//! their layout are accepted (later versions may add fields at the end);
//! shorter ones are an error. Text is decoded leniently: bad UTF-8 from a
//! node becomes U+FFFD rather than an error.

// =============================================================================
// Imports
// =============================================================================

use std::fmt;
use std::net::Ipv4Addr;

use thiserror::Error;

use super::frame::MAX_PAYLOAD;
use super::net::{NodeKey, KEY_LEN};

// =============================================================================
// Constants
// =============================================================================

/// The protocol version this code speaks.
pub const PROTOCOL_VERSION: u16 = 1;
/// Longest device name in `DEV_CONNECTED`.
pub const MAX_NAME: usize = 64;
/// Longest serial number in `NODE_BOARD` (firmware 0.11.26).
pub const MAX_NODE_SERIAL: usize = 32;
/// Longest `LOG` text.
pub const MAX_LOG_TEXT: usize = 200;

/// Message type numbers (§4).
#[allow(missing_docs)] // the names are the documentation
pub mod kind {
    pub const HELLO: u8 = 0x01;
    pub const SYNC: u8 = 0x02;
    pub const DEV_CONNECTED: u8 = 0x10;
    pub const DEV_DISCONNECTED: u8 = 0x11;
    pub const INPUT_REPORT: u8 = 0x12;
    pub const OUTPUT_REPORT: u8 = 0x13;
    pub const HANDOFF_OVERRIDES: u8 = 0x14;
    pub const INPUT_OFFER: u8 = 0x15;
    pub const INPUT_BATCH: u8 = 0x16;
    pub const PING: u8 = 0x20;
    pub const PONG: u8 = 0x21;
    pub const LOG: u8 = 0x22;
    pub const ERROR: u8 = 0x23;
    pub const LINK_QUALITY: u8 = 0x24;
    pub const NODE_BOARD: u8 = 0x25;
    pub const RADIO_STATS: u8 = 0x26;
    pub const RADIO_WATCH: u8 = 0x27;
    pub const SETUP_NETWORK_GET: u8 = 0x28;
    pub const SETUP_NETWORK: u8 = 0x29;
    pub const WIFI_CHANGE: u8 = 0x2A;
    pub const WIFI_CHANGE_STATE: u8 = 0x2B;
    pub const CAPTURE_START: u8 = 0x2C;
    pub const CAPTURE_STEP: u8 = 0x2D;
    pub const GET_REPORT: u8 = 0x60;
    pub const REPORT_REPLY: u8 = 0x61;
    pub const NET_SETUP: u8 = 0x70;
    pub const NET_SETUP_DONE: u8 = 0x71;
    pub const WIFI_SETUP: u8 = 0x72;
    pub const WIFI_SETUP_DONE: u8 = 0x73;
    pub const WIFI_STATUS: u8 = 0x74;
    pub const WIFI_SCAN: u8 = 0x75;
    pub const WIFI_SCAN_RESULT: u8 = 0x76;
    pub const UPDATE_BEGIN: u8 = 0x77;
    pub const UPDATE_READY: u8 = 0x78;
    pub const UPDATE_DATA: u8 = 0x79;
    pub const UPDATE_ACK: u8 = 0x7A;
    pub const UPDATE_END: u8 = 0x7B;
    pub const UPDATE_DONE: u8 = 0x7C;
    pub const BLUETOOTH_SET: u8 = 0x7D;
    pub const BLUETOOTH_STATE: u8 = 0x7E;
    pub const SCAN_START: u8 = 0x30;
    pub const SCAN_STOP: u8 = 0x31;
    pub const SCAN_RESULT: u8 = 0x32;
    pub const SCAN_DONE: u8 = 0x33;
    pub const PAIR: u8 = 0x34;
    pub const PAIR_PROGRESS: u8 = 0x35;
    pub const PAIR_PROMPT: u8 = 0x36;
    pub const PAIR_INPUT: u8 = 0x37;
    pub const PAIR_RESULT: u8 = 0x38;
    pub const BOND_DELETE: u8 = 0x39;
    pub const BOND_DELETED: u8 = 0x3A;
    pub const BONDS_GET: u8 = 0x3B;
    pub const BOND_RECORD: u8 = 0x3C;
    pub const BONDS_END: u8 = 0x3D;
    pub const BOND_PUSH: u8 = 0x3E;
    pub const BOND_PUSHED: u8 = 0x3F;
    pub const ARBITRATION: u8 = 0x40;
    pub const ADV_SEEN: u8 = 0x41;
    pub const CONNECT: u8 = 0x42;
    pub const CONNECT_FAILED: u8 = 0x43;
    pub const LINK_WEAK: u8 = 0x44;
    pub const HANDOFF: u8 = 0x45;
    pub const IDENTITY: u8 = 0x46;
    pub const IDENTITY_GET: u8 = 0x47;
    pub const IDENTITY_RECORD: u8 = 0x48;
    pub const IDENTITY_PUSH: u8 = 0x49;
    pub const IDENTITY_PUSHED: u8 = 0x4A;
    pub const DEV_DROP: u8 = 0x4B;
    pub const DEV_DROPPED: u8 = 0x4C;
    pub const UNKNOWN_DEVICE: u8 = 0x4D;
    pub const UNKNOWN_ANSWER: u8 = 0x4E;
    pub const SLOTS_GET: u8 = 0x90;
    pub const SLOTS: u8 = 0x91;
    pub const SLOT_SET: u8 = 0x92;
    pub const SLOT_DISABLE: u8 = 0x93;
    pub const SLOT_RESULT: u8 = 0x94;
    pub const SHARE_DIGEST: u8 = 0xA0;
    pub const SHARE_INDEX: u8 = 0xA1;
    pub const SHARE_FETCH: u8 = 0xA2;
    pub const SHARE_CHANGES: u8 = 0xA3;
    pub const CLUSTER: u8 = 0xA4;
    pub const NODE_SETTINGS: u8 = 0x7F;
    pub const CONSOLE_INPUT: u8 = 0xB0;
    pub const CONSOLE_INPUT_ACK: u8 = 0xB1;
    pub const CONSOLE_OUTPUT: u8 = 0xB2;
    pub const CONSOLE_STATUS: u8 = 0xB3;
    pub const SWITCH2_WAKE: u8 = 0xB4;
    pub const SWITCH2_WAKE_DONE: u8 = 0xB5;
    pub const SWITCH2_HEARD: u8 = 0xB6;
    pub const AUDIO_FORMAT: u8 = 0xC0;
    pub const AUDIO_PLAY: u8 = 0xC1;
    pub const AUDIO_DATA: u8 = 0xC2;
    pub const AUDIO_VOLUME: u8 = 0xC3;
    pub const AUDIO_STATUS: u8 = 0xC4;
    pub const AUDIO_CALL: u8 = 0xC5;
    pub const AUDIO_MIC: u8 = 0xC6;
    pub const AUDIO_VOICE: u8 = 0xC7;
    pub const AUDIO_WATCH: u8 = 0xCB;
    pub const AUDIO_HEARD: u8 = 0xCC;
    pub const PAD_SET: u8 = 0xB8;
    pub const PAD_IDENTITY: u8 = 0xB9;
    pub const PAD_STATUS: u8 = 0xBA;
    pub const PAD_REPORT: u8 = 0xBB;
    pub const PAD_ASK: u8 = 0xBC;
    pub const TV_SET: u8 = 0xC8;
    pub const TV_INPUT: u8 = 0xC9;
    pub const TV_STATUS: u8 = 0xCA;
}

/// `NODE_SETTINGS` keys (`protocol/tunnel.md` §13). `0x80` and up are
/// actions: the node does them and doesn't list them.
#[allow(missing_docs)] // the names are the documentation
pub mod setting {
    pub const MAX_DEVICES: u8 = 0x01;
    /// The status light: [`super::light`] (Quiet: firmware 0.11.18).
    pub const STATUS_LIGHT: u8 = 0x02;
    pub const TX_POWER: u8 = 0x03;
    /// i8 dBm, -127 to 0 (0: never drop a weak Classic link) (§14).
    pub const WEAK_LINK_BELOW: u8 = 0x04;
    /// u8 seconds, 1 to 255: how long a dropped device is refused.
    pub const REFUSE_FOR: u8 = 0x05;
    /// i8 dBm, -127 to 0 (0: handoff off).
    pub const HANDOFF_BELOW: u8 = 0x06;
    /// u8 seconds, 1 to 60.
    pub const HANDOFF_AFTER: u8 = 0x07;
    /// u8 seconds, 1 to 255.
    pub const HANDOFF_COOLDOWN: u8 = 0x08;
    /// The kinds of device that may be handed off: u8 bits 0 mouse, 1
    /// keyboard, 2 controller, 3 other (default 0x0F) (firmware 0.11.18,
    /// `crate::hid_kind`).
    pub const HANDOFF_KINDS: u8 = 0x0E;
    /// A short press of the node's BOOTSEL button pairs: u8 0 off, 1 on
    /// (§17, firmware 0.11.10).
    pub const BOOTSEL_PAIRING: u8 = 0x09;
    /// Unknown devices that try to connect: u8 0 refuse, 1 ask (§17).
    pub const UNKNOWN_DEVICES: u8 = 0x0A;
    /// The node's own read-only status page on port 80 of its Wi-Fi
    /// address: u8 0 off, 1 on (default) (firmware 0.11.15).
    pub const STATUS_PAGE: u8 = 0x0C;
    /// The room name that page shows: UTF-8, 0 to [`super::MAX_ROOM_NAME`]
    /// bytes, no NUL (firmware 0.11.15).
    pub const ROOM_NAME: u8 = 0x0D;
    /// The status light fitted: kind, three GPIOs, flags (Pico firmware
    /// 0.13.0; `crate::web::fitted_light`).
    pub const LIGHT_FITTED: u8 = 0x0F;
    /// A fitted light's brightness, % (5 to 100).
    pub const LIGHT_LEVEL: u8 = 0x10;
    /// Bluetooth off after this long without a server: u16 LE seconds, 5 to
    /// 3600 (default 30); 0 never (firmware 0.14.0).
    pub const REST_AFTER: u8 = 0x11;
    /// What its USB port is for: [`super::usb_port`] (firmware 0.17.0).
    pub const USB_PORT: u8 = 0x12;
    /// What a console the node is plugged into is shown (firmware 0.20.0).
    pub const CONSOLE_KINDS: u8 = 0x13;
    pub const IDENTIFY: u8 = 0x80;
    pub const RESTART: u8 = 0x81;
}

/// USB port values (`setting::USB_PORT`, §13).
#[allow(missing_docs)] // the names are the documentation
pub mod usb_port {
    pub const COMPUTER: u8 = 0;
    /// Four wired Pro Controllers (§23), from the node's next start.
    pub const CONSOLE: u8 = 1;
    /// A computer's; the node is a Bluetooth controller (§27, firmware 0.26.0).
    pub const BLUETOOTH: u8 = 2;
}

/// Status light values (`setting::STATUS_LIGHT`, §13).
#[allow(missing_docs)] // the names are the documentation
pub mod light {
    pub const OFF: u8 = 0;
    pub const ON: u8 = 1;
    /// Off, with a short blink every few seconds (firmware 0.11.18).
    pub const QUIET: u8 = 2;
}

/// Most entries in one `HANDOFF_OVERRIDES`: one per bond a node can hold
/// (16 LE and 16 Classic).
pub const MAX_HANDOFF_OVERRIDES: usize = 32;

/// Longest room name a node keeps (`setting::ROOM_NAME`), bytes.
pub const MAX_ROOM_NAME: usize = 32;
/// Longest Wi-Fi network name (SSID), bytes.
pub const MAX_SSID: usize = 32;
/// Longest Wi-Fi password (WPA2 passphrase), bytes.
pub const MAX_WIFI_PASSWORD: usize = 63;
/// Most networks in one `WIFI_SCAN_RESULT`.
pub const MAX_SCAN_NETWORKS: usize = 24;
/// `NODE_BOARD` feature: the node takes firmware updates over the tunnel.
pub const NODE_BOARD_UPDATES: u8 = 0x01;
/// [`Message::NodeBoard`]: it plays sound on Bluetooth headphones (§25).
pub const NODE_BOARD_AUDIO: u8 = 0x04;
/// [`Message::NodeBoard`]: it can be a TV box's remote (§26).
pub const NODE_BOARD_TV: u8 = 0x08;
/// [`Message::NodeBoard`]: it can be a Bluetooth controller (§27).
pub const NODE_BOARD_PAD: u8 = 0x10;
/// [`Message::NodeBoard`]: it opens the microphone of headphones (§25).
pub const NODE_BOARD_MIC: u8 = 0x20;
/// Most headphones in one [`Message::AudioWatch`].
pub const MAX_WATCHED: usize = 8;
/// The longest name of one there, bytes: an advert has room for no more.
pub const MAX_WATCHED_NAME: usize = 29;
/// A frame of [`Message::AudioVoice`]: 7.5 ms, bytes.
pub const VOICE_FRAME: usize = 60;
/// The longest name, neutral report and descriptor a [`PadDevice`] takes,
/// and the longest report [`Message::PadReport`] does, bytes.
pub const MAX_PAD_NAME: usize = 32;
/// See [`MAX_PAD_NAME`].
pub const MAX_PAD_NEUTRAL: usize = 128;
/// See [`MAX_PAD_NAME`].
pub const MAX_PAD_DESCRIPTOR: usize = 1024;
/// See [`MAX_PAD_NAME`].
pub const MAX_PAD_REPORT: usize = 560;
/// [`Message::PadReport`]'s type bit for the answer to [`Message::PadAsk`].
pub const PAD_ANSWER: u8 = 0x10;
/// The longest name [`TvSet::Pair`] takes, bytes.
pub const MAX_TV_NAME: usize = 20;
/// [`Message::Pair`]'s flag for a device that plays sound.
const PAIR_AUDIO: u8 = 0x01;
/// The most frames in one `AUDIO_DATA`: A2DP counts them in four bits.
pub const MAX_AUDIO_FRAMES: u8 = 15;

/// How many controllers a console's node is (§23).
pub const CONSOLE_SLOTS: usize = 4;
/// A slot in a `CONSOLE_INPUT`: buttons u24, four sticks u16.
const CONSOLE_SLOT: usize = 11;
/// ...and with how it moves.
const CONSOLE_SLOT_MOTION: usize = 23;
/// ...and with how far the triggers are pulled.
const CONSOLE_SLOT_TRIGGERS: usize = 25;
/// ...and with how far a mouse has gone.
const CONSOLE_SLOT_MOUSE: usize = 30;
/// A slot in a `CONSOLE_OUTPUT`: 8 bytes of rumble, the lights.
const CONSOLE_OUTPUT_SLOT: usize = 9;
/// ...and with two motors.
const CONSOLE_OUTPUT_SLOT_MOTORS: usize = 11;

/// `LINK_QUALITY` rssi meaning the node has no reading (§11).
pub const RSSI_NOT_AVAILABLE: i8 = 127;
/// The fixed start of a `BOND_RECORD`: transport, address type, address (§12).
pub const BOND_PREFIX: usize = 8;
/// Largest `BOND_RECORD` accepted. The firmware's are well under this (an
/// LE bond is about 54 bytes); the limit only bounds what's kept.
pub const MAX_BOND_RECORD: usize = 256;
/// A shared identity's length: address, IR and ER (§15).
pub const IDENTITY_LEN: usize = 38;

// =============================================================================
// Types
// =============================================================================

/// How a device is connected to its node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Bluetooth Classic (BR/EDR).
    Classic,
    /// Bluetooth Low Energy.
    Le,
    /// A value this version doesn't know.
    Other(u8),
}

/// How a `GET_REPORT` went (`REPORT_REPLY` status, §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyStatus {
    /// The report is in the reply.
    Ok,
    /// The device refused (HID handshake error, or an ATT error).
    Refused,
    /// Another `GET_REPORT` for the device was still running.
    Busy,
    /// The device has no such report.
    NoSuchReport,
    /// The device didn't answer in time.
    TimedOut,
    /// The node couldn't send the request.
    SendFailed,
    /// A status this version doesn't know.
    Other(u8),
}

impl ReplyStatus {
    /// Decodes the status byte.
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Ok,
            1 => Self::Refused,
            2 => Self::Busy,
            3 => Self::NoSuchReport,
            4 => Self::TimedOut,
            5 => Self::SendFailed,
            other => Self::Other(other),
        }
    }

    /// The status byte.
    pub fn to_byte(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Refused => 1,
            Self::Busy => 2,
            Self::NoSuchReport => 3,
            Self::TimedOut => 4,
            Self::SendFailed => 5,
            Self::Other(byte) => byte,
        }
    }
}

/// Where a device's vendor and product IDs come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdSource {
    /// Not known; the IDs are 0.
    Unknown,
    /// Assigned by the Bluetooth SIG.
    BluetoothSig,
    /// Assigned by the USB-IF, so they can be presented as USB IDs as they are.
    UsbIf,
    /// A value this version doesn't know.
    Other(u8),
}

/// `HELLO`: who the node is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    /// The node's protocol version.
    pub protocol_version: u16,
    /// Firmware version: major, minor, patch.
    pub firmware: [u8; 3],
    /// Devices the node can hold at once.
    pub max_devices: u8,
    /// Largest payload the node accepts.
    pub max_payload: u16,
}

/// `DEV_CONNECTED`: a device is connected and its report descriptor known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevConnected {
    /// The node's index for the device.
    pub dev: u8,
    /// Classic or LE.
    pub transport: Transport,
    /// 0 public, 1 random (LE only).
    pub address_type: u8,
    /// Bluetooth address, most significant byte first.
    pub address: [u8; 6],
    /// Where the IDs below come from.
    pub id_source: IdSource,
    /// Vendor ID, 0 if unknown.
    pub vendor_id: u16,
    /// Product ID, 0 if unknown.
    pub product_id: u16,
    /// Product version, 0 if unknown.
    pub version: u16,
    /// The device's name.
    pub name: String,
    /// The HID report descriptor.
    pub descriptor: Vec<u8>,
}

/// A Wi-Fi password on its way to a node. `Debug` doesn't show it, and its
/// bytes are overwritten with zeros when it's dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiPassword(Vec<u8>);

/// `WIFI_STATUS`: the node's Wi-Fi and network-link state (firmware 0.8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiStatus {
    /// A network is stored.
    pub configured: bool,
    /// CYW43 link status: 0 down, 1 joining, 2 joined without an address,
    /// 3 up, -1 failed, -2 network not found, -3 wrong password.
    pub link_status: i8,
    /// Signal, dBm; 0 when unknown.
    pub rssi: i8,
    /// The node's address; 0.0.0.0 when it has none.
    pub ipv4: Ipv4Addr,
    /// The tunnel over Wi-Fi: 0 idle, 1 connecting, 2 handshake, 3 connected.
    pub net: u8,
    /// The stored network's name.
    pub ssid: String,
    /// The access point's channel; 0 when unknown (firmware before 0.14.1,
    /// Pico boards before 0.14.7, and a Pico that joined by name only).
    pub channel: u8,
}

/// One network in a `WIFI_SCAN_RESULT` (firmware 0.8.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// The network's name.
    pub ssid: String,
    /// Signal, dBm.
    pub rssi: i8,
    /// It needs a password.
    pub secured: bool,
    /// The 2.4 GHz channel.
    pub channel: u8,
}

/// What a node's radio heard and carried in about a second
/// (`RADIO_STATS`, §11).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadioStats {
    /// It listened for adverts, at least for a part of it.
    pub listening: bool,
    /// How long it was, ms.
    pub period_ms: u16,
    /// It listens for `scan_window` of every `scan_interval`, 0.625 ms each;
    /// 0: not known.
    pub scan_interval: u16,
    /// See `scan_interval`.
    pub scan_window: u16,
    /// Adverts heard.
    pub adverts: u16,
    /// About how many devices sent them.
    pub senders: u16,
    /// The longest time without one, ms.
    pub silence_ms: u16,
    /// Events the adapter sent over USB.
    pub events: u16,
    /// Of those, the ones that came behind another in the same USB read (PC
    /// nodes only).
    pub events_behind: u16,
    /// Its connected devices.
    pub links: Vec<RadioLink>,
}

/// One connected device in [`RadioStats`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadioLink {
    /// The node's index for it.
    pub dev: u8,
    /// What `map` is: 0 not known, 1 the 37 LE channels, 2 the 79 Classic.
    pub map_kind: u8,
    /// LE: how often they meet, 1.25 ms each; 0 for Classic.
    pub interval: u16,
    /// Packets from the device.
    pub packets_in: u16,
    /// Packets to it.
    pub packets_out: u16,
    /// Bytes from it, headers included.
    pub bytes_in: u16,
    /// Bytes to it.
    pub bytes_out: u16,
    /// A bit per channel in use.
    pub map: [u8; 10],
}

impl RadioLink {
    /// The channels it doesn't use; `None` if the map isn't known.
    #[must_use]
    pub fn avoided(&self) -> Option<Vec<u8>> {
        let channels = match self.map_kind {
            1 => 37,
            2 => 79,
            _ => return None,
        };
        let used = |c: &u8| self.map[usize::from(c / 8)] & (1 << (c % 8)) != 0;
        Some((0..channels).filter(|c| !used(c)).collect())
    }
}

/// One device heard by a node's scan (`SCAN_RESULT`, §12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    /// Classic or LE.
    pub transport: Transport,
    /// LE address type (0 for Classic).
    pub address_type: u8,
    /// Bluetooth address, most significant byte first.
    pub address: [u8; 6],
    /// Signal, dBm.
    pub rssi: i8,
    /// Classic class of device (24 bits); 0 for LE.
    pub class_of_device: u32,
    /// LE appearance; 0 if none.
    pub appearance: u16,
    /// Bit 0: already paired on this node; bit 1: in pairing mode.
    pub flags: u8,
    /// The device's name, if heard yet (may be empty).
    pub name: String,
}

/// A device that isn't paired on a node and tries to connect to it
/// (`UNKNOWN_DEVICE`, §17): the node waits `seconds` for `UNKNOWN_ANSWER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownDevice {
    /// Classic or LE.
    pub transport: Transport,
    /// LE address type (0 for Classic).
    pub address_type: u8,
    /// Bluetooth address, most significant byte first.
    pub address: [u8; 6],
    /// Classic class of device (24 bits); 0 if not known, and for LE.
    pub class_of_device: u32,
    /// LE appearance; 0 if none.
    pub appearance: u16,
    /// How long the node waits for the answer.
    pub seconds: u8,
    /// The device's name, if the node has it (may be empty).
    pub name: String,
}

/// One bond as a node keeps it (`BOND_RECORD`, §12): link keys and all.
///
/// The service never reads the key fields, only the fixed prefix
/// (transport, address type, address), so the bytes are kept as they came.
/// `Debug` shows only the transport and address, and the bytes are
/// overwritten with zeros when it's dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct BondRecord(Vec<u8>);

/// A node's Bluetooth identity as it reports it (`IDENTITY`, §15). No keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeIdentity {
    /// The address its Bluetooth uses: the imported shared one, or its own.
    pub active: [u8; 6],
    /// The board's own (factory) address.
    pub factory: [u8; 6],
    /// Bit 0: a shared identity is imported. Bit 1: IR and ER are stored.
    pub flags: u8,
    /// Bonds stored on the node (Classic plus LE), at most 255.
    pub bonds: u8,
}

/// The shared identity (`IDENTITY_RECORD`, `IDENTITY_PUSH`, §15): the
/// address every node uses and the LE root keys IR and ER, in the byte
/// order BTstack stores them.
///
/// `Debug` shows only the address, and the bytes are overwritten with
/// zeros when it's dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedIdentity([u8; IDENTITY_LEN]);

/// One device in `HANDOFF_OVERRIDES` (§14): its address (an LE bond's
/// identity address) and its own choice, [`crate::hid_kind::Choice`] as a
/// byte (1 always moves, 2 never moves; a node treats anything else as
/// following its kind's switch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffOverride {
    /// The device's address.
    pub address: [u8; 6],
    /// 1 always, 2 never.
    pub choice: u8,
}

impl PadState {
    /// Nothing held, the sticks in the middle.
    #[must_use]
    pub const fn still() -> Self {
        Self {
            buttons: 0,
            left_x: 0x800,
            left_y: 0x800,
            right_x: 0x800,
            right_y: 0x800,
            motion: None,
            triggers: None,
            mouse: None,
        }
    }
}

/// What a player of a console holds, as a Pro Controller has it (§23.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadState {
    /// `crate::console::pro_button` bits.
    pub buttons: u32,
    /// Sticks: 12 bits, 0x800 the centre, right and up the larger.
    pub left_x: u16,
    /// Left stick, up the larger.
    pub left_y: u16,
    /// Right stick, right the larger.
    pub right_x: u16,
    /// Right stick, up the larger.
    pub right_y: u16,
    /// How it moves, if it says.
    pub motion: Option<PadMotion>,
    /// How far the left and right triggers are pulled, for a node that shows
    /// itself as controllers other than Pro ones.
    pub triggers: Option<[u8; 2]>,
    /// How far the mouse its touchpad is has gone, only together with
    /// `triggers`, for a node from firmware 0.23.0.
    pub mouse: Option<MouseTotal>,
}

/// How a controller moves, as a Pro Controller has it (§23.1): X to its top,
/// Y to its left, Z up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadMotion {
    /// 4096 is 1 g.
    pub accel: [i16; 3],
    /// 13371 / 936 is 1 °/s.
    pub gyro: [i16; 3],
}

/// How far a mouse has gone in all, right, down and wheel, wrapping: a lost
/// message loses no movement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(missing_docs)] // the names are the documentation
pub struct MouseTotal {
    pub x: u16,
    pub y: u16,
    pub wheel: u8,
}

impl Default for PadMotion {
    /// Lying still.
    fn default() -> Self {
        Self {
            accel: [0, 0, 4096],
            gyro: [0; 3],
        }
    }
}

/// A Switch 2 controller calling its console (§24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch2Call {
    /// The controller's address.
    pub controller: [u8; 6],
    /// Its USB product number: which controller it is.
    pub product: u16,
    /// The console's address.
    pub console: [u8; 6],
}

impl Switch2Call {
    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            controller: c.array()?,
            product: c.u16()?,
            console: c.array()?,
        })
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.controller);
        out.extend_from_slice(&self.product.to_le_bytes());
        out.extend_from_slice(&self.console);
    }
}

/// The sound a device takes (§25), as the node said it: nothing is checked
/// yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    /// The node's number for it.
    pub dev: u8,
    /// 0: SBC.
    pub codec: u8,
    /// Samples a second.
    pub rate: u16,
    /// 0 mono, 1 dual, 2 stereo, 3 joint stereo.
    pub channels: u8,
    /// Blocks in a frame.
    pub blocks: u8,
    /// Subbands.
    pub subbands: u8,
    /// 0 loudness, 1 SNR.
    pub allocation: u8,
    /// The least bitpool.
    pub bitpool_min: u8,
    /// The most.
    pub bitpool_max: u8,
    /// Bytes of SBC frames that fit in one Bluetooth packet.
    pub max_payload: u16,
    /// How loud it is, 0 to 127, if it said.
    pub volume: Option<u8>,
}

/// The reports a TV box's remote sends ([`Message::TvInput`], §26).
#[allow(missing_docs)] // the names are the documentation
pub mod tv_report {
    pub const KEYBOARD: u8 = 1;
    pub const MEDIA: u8 = 2;
    pub const MOUSE: u8 = 3;
    pub const PAD: u8 = 4;

    /// How many bytes report `id` has, if there's one.
    #[must_use]
    pub fn length(id: u8) -> Option<usize> {
        match id {
            KEYBOARD => Some(8),
            MEDIA => Some(4),
            MOUSE => Some(6),
            PAD => Some(13),
            _ => None,
        }
    }
}

/// What a node that is a Bluetooth controller does about its receiver (§27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadSet {
    /// Forget the one it has, and let a new one pair for so many seconds (10
    /// to 600).
    Pair(u16),
    /// No longer.
    StopPairing,
    /// Forget the one it has.
    Forget,
    /// Call it for some seconds: somebody plays.
    Call,
    /// Disconnect from it, and keep it: who plays there has another way
    /// (firmware 0.27.0).
    Leave,
}

/// A device as a receiver sees it (§27).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PadDevice {
    /// Its class of device, 24 bits.
    pub class: u32,
    /// Whose IDs these are: 1 the Bluetooth SIG's, 2 the USB-IF's.
    pub id_source: u8,
    /// Vendor ID.
    pub vendor_id: u16,
    /// Product ID.
    pub product_id: u16,
    /// Product version.
    pub version: u16,
    /// Its name, 1 to [`MAX_PAD_NAME`] bytes.
    pub name: String,
    /// The input report that says nothing is held; empty: not known.
    pub neutral: Vec<u8>,
    /// Its report descriptor.
    pub descriptor: Vec<u8>,
}

/// What a node that is a Bluetooth controller is to its receiver (§27).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PadIdentity {
    /// A Pro Controller, made from what `CONSOLE_INPUT` says is held.
    Converted,
    /// This device, passed on as it is.
    AsIs(Box<PadDevice>),
}

/// How a node that is a Bluetooth controller is with its receiver (§27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadLink {
    /// The node hasn't been told what it is.
    Unknown,
    /// It has no receiver.
    None,
    /// One may pair now.
    Pairing,
    /// It has one, which isn't connected.
    Away,
    /// Connected.
    Connected,
}

impl PadLink {
    fn of(byte: u8) -> Option<Self> {
        let all = [
            Self::Unknown,
            Self::None,
            Self::Pairing,
            Self::Away,
            Self::Connected,
        ];
        all.get(usize::from(byte)).copied()
    }
}

impl PadDevice {
    fn encode(&self, kind: u8, out: &mut Vec<u8>) -> Result<(), MessageError> {
        let (name, neutral) = (self.name.as_bytes(), &self.neutral);
        if name.is_empty() || name.len() > MAX_PAD_NAME || name.contains(&0) {
            return Err(invalid(kind, "name not 1 to 32 bytes"));
        }
        if neutral.len() > MAX_PAD_NEUTRAL
            || self.descriptor.is_empty()
            || self.descriptor.len() > MAX_PAD_DESCRIPTOR
        {
            return Err(invalid(kind, "a report or descriptor too long"));
        }
        out.extend_from_slice(&self.class.to_le_bytes()[..3]);
        out.push(self.id_source);
        for id in [self.vendor_id, self.product_id, self.version] {
            out.extend_from_slice(&id.to_le_bytes());
        }
        for bytes in [name, neutral] {
            out.push(u8::try_from(bytes.len()).unwrap_or_default()); // checked above
            out.extend_from_slice(bytes);
        }
        out.extend_from_slice(&self.descriptor);
        Ok(())
    }

    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        let class: [u8; 3] = c.array()?;
        let device = Self {
            class: u32::from_le_bytes([class[0], class[1], class[2], 0]),
            id_source: c.u8()?,
            vendor_id: c.u16()?,
            product_id: c.u16()?,
            version: c.u16()?,
            ..Self::default()
        };
        let length = usize::from(c.u8()?);
        let name = String::from_utf8_lossy(c.take(length)?).into_owned();
        let length = usize::from(c.u8()?);
        let neutral = c.take(length)?.to_vec();
        Ok(Self {
            name,
            neutral,
            descriptor: c.rest_nonempty()?,
            ..device
        })
    }
}

/// What a node does about its TV box (§26).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TvSet {
    /// Let one pair, for so long, under this name.
    Pair {
        /// 10 to 600.
        seconds: u16,
        /// 1 to [`MAX_TV_NAME`] bytes.
        name: String,
    },
    /// No longer.
    StopPairing,
    /// Forget the one it has.
    Forget,
}

/// How a node is with its TV box (§26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TvState {
    /// It has none.
    None,
    /// One may pair now.
    Pairing,
    /// It has one, which isn't connected.
    Away,
    /// Connected, not listening yet.
    Connected,
    /// It takes presses.
    Ready,
}

impl TvState {
    fn of(byte: u8) -> Option<Self> {
        let all = [
            Self::None,
            Self::Pairing,
            Self::Away,
            Self::Connected,
            Self::Ready,
        ];
        all.get(usize::from(byte)).copied()
    }
}

/// How a node's sound goes (§25). The counts are since the device connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioStatus {
    /// The node's number for the device.
    pub dev: u8,
    /// 0 stopped, 1 filling, 2 playing.
    pub state: u8,
    /// Sound it holds, ms.
    pub waiting_ms: u16,
    /// Packets that never came.
    pub missing: u16,
    /// Packets that came too late, or found no room.
    pub late: u16,
    /// Times it ran out.
    pub empty: u16,
}

impl AudioFormat {
    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            dev: c.u8()?,
            codec: c.u8()?,
            rate: c.u16()?,
            channels: c.u8()?,
            blocks: c.u8()?,
            subbands: c.u8()?,
            allocation: c.u8()?,
            bitpool_min: c.u8()?,
            bitpool_max: c.u8()?,
            max_payload: c.u16()?,
            volume: Some(c.u8()?).filter(|v| *v <= 127),
        })
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[self.dev, self.codec]);
        out.extend_from_slice(&self.rate.to_le_bytes());
        out.extend_from_slice(&[
            self.channels,
            self.blocks,
            self.subbands,
            self.allocation,
            self.bitpool_min,
            self.bitpool_max,
        ]);
        out.extend_from_slice(&self.max_payload.to_le_bytes());
        out.push(self.volume.unwrap_or(0xFF));
    }
}

impl AudioStatus {
    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            dev: c.u8()?,
            state: c.u8()?,
            waiting_ms: c.u16()?,
            missing: c.u16()?,
            late: c.u16()?,
            empty: c.u16()?,
        })
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[self.dev, self.state]);
        for count in [self.waiting_ms, self.missing, self.late, self.empty] {
            out.extend_from_slice(&count.to_le_bytes());
        }
    }
}

/// A button change in a [`ConsoleInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleChange {
    /// How far the state it came with is behind the message's.
    pub behind: u16,
    /// Whose, 0 to 3.
    pub slot: u8,
    /// The slot's buttons from then on.
    pub buttons: u32,
}

/// `CONSOLE_INPUT` (§23.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsoleInput {
    /// From 1, one more for each new state.
    pub number: u32,
    /// What each slot holds; `None`: nobody plays there.
    pub slots: [Option<PadState>; CONSOLE_SLOTS],
    /// The button changes the node hasn't confirmed, oldest first.
    pub changes: Vec<ConsoleChange>,
}

/// What a console asks of one of its controllers (§23.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleWants {
    /// HD rumble in its plain two-band form, the left actuator first.
    pub rumble: [u8; 8],
    /// The player lights: bits 0-3 on, bits 4-7 flashing.
    pub lights: u8,
    /// The strong and the weak motor, from a node that shows itself as
    /// controllers other than Pro ones.
    pub motors: [u8; 2],
}

/// One entry of a `NODE_SETTINGS` (§13): a key and its value bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSetting {
    /// The setting (see [`setting`]).
    pub key: u8,
    /// Its value, at most 255 bytes (its length is a u8).
    pub value: Vec<u8>,
}

/// How many key slots a node has (`protocol/tunnel.md` §20).
pub const SLOT_COUNT: usize = 8;
/// The "slot" number for USB in `SLOTS` (the link's slot, `changed_by`).
pub const SLOT_USB: u8 = 0xFE;

/// One key slot as a node reports it in `SLOTS` (§20.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotInfo {
    /// 0 empty, 1 in use, 2 disabled.
    pub state: u8,
    /// How many times the slot has changed.
    pub counter: u32,
    /// The slot that made the last change, or [`SLOT_USB`].
    pub changed_by: u8,
    /// The first 8 bytes of SHA-256 of the link key.
    pub link_fingerprint: [u8; 8],
    /// The first 8 bytes of SHA-256 of the signing key.
    pub signing_fingerprint: [u8; 8],
}

impl SlotInfo {
    /// An empty slot.
    pub const EMPTY: Self = Self {
        state: 0,
        counter: 0,
        changed_by: 0,
        link_fingerprint: [0; 8],
        signing_fingerprint: [0; 8],
    };
}

/// The slot part of a `NET_SETUP` (§20.1): the slot number and that slot's
/// signing public key. `Debug` doesn't show the key.
#[derive(Clone, PartialEq, Eq)]
pub struct NetSetupSlot {
    /// The slot to fill, 0 to 7.
    pub slot: u8,
    /// The slot's signing public key (SEC1 uncompressed P-256).
    pub signing_key: Box<[u8; 65]>,
}

impl fmt::Debug for NetSetupSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetSetupSlot")
            .field("slot", &self.slot)
            .finish_non_exhaustive()
    }
}

/// The keys of a `SLOT_SET`: a link key (32 bytes) then a signing public
/// key (65 bytes). `Debug` doesn't show them, and they are overwritten with
/// zeros when this is dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct SlotKeys([u8; SLOT_KEYS_LEN]);

/// A link key's length.
const SLOT_LINK_KEY_LEN: usize = 32;
/// A signing public key's length (uncompressed P-256 point).
const SLOT_SIGNING_KEY_LEN: usize = 65;
const SLOT_KEYS_LEN: usize = SLOT_LINK_KEY_LEN + SLOT_SIGNING_KEY_LEN;

impl SlotKeys {
    /// Keys from a link key and a signing public key.
    #[must_use]
    pub fn new(link_key: [u8; SLOT_LINK_KEY_LEN], signing_key: [u8; SLOT_SIGNING_KEY_LEN]) -> Self {
        let mut bytes = [0u8; SLOT_KEYS_LEN];
        bytes[..SLOT_LINK_KEY_LEN].copy_from_slice(&link_key);
        bytes[SLOT_LINK_KEY_LEN..].copy_from_slice(&signing_key);
        Self(bytes)
    }

    /// Both keys as sent: link key then signing key. Never log them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; SLOT_KEYS_LEN] {
        &self.0
    }

    /// The link key. Never log it.
    #[must_use]
    pub fn link_key(&self) -> &[u8] {
        &self.0[..SLOT_LINK_KEY_LEN]
    }

    /// The signing public key.
    #[must_use]
    pub fn signing_key(&self) -> &[u8] {
        &self.0[SLOT_LINK_KEY_LEN..]
    }
}

impl fmt::Debug for SlotKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SlotKeys(..)")
    }
}

impl Drop for SlotKeys {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

/// Part of a sharing message's body, which may hold shared pairings:
/// `Debug` shows only its length, and it is wiped when dropped.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ShareBody(pub Vec<u8>);

impl fmt::Debug for ShareBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ShareBody({} bytes)", self.0.len())
    }
}

impl Drop for ShareBody {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// Headphones a node listens for ([`Message::AudioWatch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    /// Their address.
    pub address: [u8; 6],
    /// Their own name, as much of it as an advert could have.
    name: Vec<u8>,
}

impl Watched {
    /// Those at `address`, called `name`.
    #[must_use]
    pub fn new(address: [u8; 6], name: &str) -> Self {
        let mut name = name.as_bytes().to_vec();
        name.truncate(MAX_WATCHED_NAME);
        Self { address, name }
    }
}

/// How a headphones' microphone is ([`Message::AudioMic`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MicState {
    /// Nobody listens.
    #[default]
    Closed,
    /// It's wanted.
    Opening,
    /// It's heard.
    Open,
    /// It can't be opened, and why ([`MicState::why`]).
    Refused(u8),
}

/// A message (§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Node → service: who the node is.
    Hello(Hello),
    /// Service → node: send `HELLO` and every connected device.
    Sync,
    /// Node → service: a device connected.
    DevConnected(DevConnected),
    /// Node → service: a device went away, with the HCI reason (0 if unknown).
    DevDisconnected {
        /// The node's index for the device.
        dev: u8,
        /// Bluetooth disconnect reason.
        reason: u8,
    },
    /// Node → service: an input report, report ID first if the device uses IDs.
    InputReport {
        /// The node's index for the device.
        dev: u8,
        /// The report bytes.
        report: Vec<u8>,
    },
    /// Service → node: a report for the device.
    OutputReport {
        /// The node's index for the device.
        dev: u8,
        /// 2 output, 3 feature.
        report_type: u8,
        /// The report bytes, report ID first if the device uses IDs.
        report: Vec<u8>,
    },
    /// Service → node: read a report from the device (firmware 0.5).
    GetReport {
        /// The node's index for the device.
        dev: u8,
        /// 1 input, 2 output, 3 feature.
        report_type: u8,
        /// 0 if the device doesn't use report IDs.
        report_id: u8,
        /// Echoed in the `REPORT_REPLY`.
        request: u16,
    },
    /// Node → service: the answer to a `GET_REPORT`.
    ReportReply {
        /// The node's index for the device.
        dev: u8,
        /// From the `GET_REPORT`.
        request: u16,
        /// See [`ReplyStatus`].
        status: ReplyStatus,
        /// From the `GET_REPORT`.
        report_type: u8,
        /// The report, report ID first if the device uses IDs. Empty unless
        /// the status is [`ReplyStatus::Ok`].
        report: Vec<u8>,
    },
    /// Either way: please answer with `PONG`.
    Ping {
        /// Echoed in the answer.
        cookie: u32,
    },
    /// Either way: the answer to a `PING`.
    Pong {
        /// From the `PING`.
        cookie: u32,
        /// The `PING` frame's timestamp.
        ping_time: u32,
    },
    /// Node → service: a log line. Level 1 error to 4 debug.
    Log {
        /// 1 error, 2 warning, 3 info, 4 debug.
        level: u8,
        /// The line.
        text: String,
    },
    /// Either way: a frame couldn't be acted on.
    Error {
        /// 1 unknown type, 2 too short, 3 no such device, 4 report refused.
        code: u8,
        /// Type of the frame that caused it.
        frame_type: u8,
        /// Seq of the frame that caused it.
        frame_seq: u16,
    },
    /// Service → node, over USB only: the key and address for the tunnel
    /// over Wi-Fi (§8). Its `Debug` doesn't show the key.
    NetSetup {
        /// The node's key.
        key: NodeKey,
        /// The service's IPv4 address on the LAN.
        address: Ipv4Addr,
        /// The TCP port the service listens on.
        port: u16,
        /// Firmware 0.12.0 and later: the slot to fill and its signing
        /// public key (§20.1); `None` is the 38-byte form (slot 0).
        slot: Option<NetSetupSlot>,
    },
    /// Node → service: the answer to `NET_SETUP`.
    NetSetupDone {
        /// 0 stored, 1 refused.
        status: u8,
    },
    /// Service → node, over USB only: join this Wi-Fi network (an empty
    /// SSID forgets the stored one). Its `Debug` doesn't show the password.
    WifiSetup {
        /// The network's name; empty to forget.
        ssid: Vec<u8>,
        /// Its password: empty for an open network, else 8 to 63 bytes.
        password: WifiPassword,
    },
    /// Node → service: the answer to `WIFI_SETUP`.
    WifiSetupDone {
        /// 0 stored and joining, 1 refused.
        status: u8,
    },
    /// Node → service: its Wi-Fi state, on each change and after `SYNC`.
    WifiStatus(WifiStatus),
    /// Service → node, over USB only: scan for Wi-Fi networks (firmware 0.8.3).
    WifiScan,
    /// Service → node: `WIFI_CHANGE`, a new Wi-Fi network, over Wi-Fi too
    /// (§8, firmware 0.21.0).
    WifiChange {
        /// Which change, for the answer.
        id: u32,
        /// Go back to the old network if a server can't be reached.
        test: bool,
        /// The network's name.
        ssid: Vec<u8>,
        /// Its password; empty for an open network.
        password: WifiPassword,
    },
    /// Node → service: `WIFI_CHANGE_STATE`, how the last change went.
    WifiChangeState {
        /// Which change.
        id: u32,
        /// 0 refused, 1 trying, 2 kept, 3 went back, 4 stored untested.
        state: u8,
        /// Why, for one refused or taken back (§8).
        why: i8,
    },
    /// `SETUP_NETWORK_GET`: asks for the node's phone set-up network (§8).
    SetupNetworkGet,
    /// `SETUP_NETWORK`: that network's name and password.
    SetupNetwork {
        /// Its name.
        ssid: String,
        /// Its password; empty if the node couldn't store one.
        password: WifiPassword,
    },
    /// Node → service: the scan ended.
    WifiScanResult {
        /// 0 done, 1 couldn't scan.
        status: u8,
        /// The networks found, strongest first.
        networks: Vec<WifiNetwork>,
    },
    /// Service → node: a firmware update follows (docs/ota.md §3).
    UpdateBegin {
        /// The image's size, bytes.
        size: u32,
        /// The image's SHA-256.
        sha256: [u8; 32],
        /// Its version, major/minor/patch.
        version: [u8; 3],
        /// The signature (ECDSA P-256, r‖s) by this PC's firmware signing
        /// key over the size, hash and version (docs/ota.md §9). Firmware
        /// 0.11.13 and later refuse an update without it; older firmware
        /// refuses one with it (`None` is the 39-byte form they take).
        signature: Option<[u8; 64]>,
        /// The owner confirmed going back to an older version: a flags byte
        /// (bit 0) after the signature, for firmware 0.11.25 and later
        /// (docs/ota.md §9). Sent only when set, and only with a signature.
        older: bool,
        /// Firmware 0.12.0 and later: the key slot whose signing key made the
        /// signature (§20.5). Sent only with a signature; `None` means slot 0.
        slot: Option<u8>,
    },
    /// Node → service: the answer to `UPDATE_BEGIN`.
    UpdateReady {
        /// 0 ok, 1 busy, 2 too big, 3 no partition table, 4 bad request,
        /// 5 not signed by this node's key, 6 older than the node accepts,
        /// 7 no updates on this board, 8 couldn't check the signature.
        status: u8,
        /// The largest data chunk it accepts, bytes. With status 8, the
        /// node's largest free memory block (0 if not known).
        chunk: u16,
    },
    /// Service → node: part of the image.
    UpdateData {
        /// Where `data` goes in the image.
        offset: u32,
        /// The bytes (at most the node's chunk).
        data: Vec<u8>,
    },
    /// Node → service: the answer to `UPDATE_DATA`.
    UpdateAck {
        /// The offset of the next byte it wants.
        offset: u32,
        /// 0 ok, 1 out of order, 2 flash error, 3 not started.
        status: u8,
    },
    /// Service → node: the whole image was sent; check it and restart.
    UpdateEnd,
    /// Node → service: the answer to `UPDATE_END`.
    UpdateDone {
        /// 0 verified (restarting), 1 hash mismatch, 2 size mismatch,
        /// 3 flash error, 4 not started, 5 signature doesn't match.
        status: u8,
    },
    /// Service → node: turn the node's Bluetooth on or off (firmware
    /// 0.9.2, `protocol/tunnel.md` §10). The node keeps it in flash.
    BluetoothSet {
        /// On (1) or off (0).
        enabled: bool,
    },
    /// Node → service: whether its Bluetooth is on. Sent after `HELLO`, in
    /// answer to every `BLUETOOTH_SET`, and when the console changes it.
    BluetoothState {
        /// On (1) or off (0).
        enabled: bool,
    },
    /// Node → service: which board the node is, after `HELLO` (firmware
    /// 0.11.16, `protocol/tunnel.md` §4.1).
    NodeBoard {
        /// [`NODE_BOARD_UPDATES`] and later bits.
        features: u8,
        /// The Pico SDK's board name, such as `pico2_w`.
        board: String,
        /// The node's serial number (firmware 0.11.26): how a node on a
        /// USB-serial chip (ESP32) is known, since its USB descriptor is the
        /// chip's.
        serial: Option<String>,
    },
    /// Node → service: a connected device's signal (firmware 0.9.5,
    /// `protocol/tunnel.md` §11), once a second for each device.
    LinkQuality {
        /// The node's index for the device.
        dev: u8,
        /// dBm as the node's controller reports it; [`RSSI_NOT_AVAILABLE`]
        /// when it has none (see [`Message::link_quality_dbm`]).
        rssi: i8,
    },
    /// Node → service, once a second after `RADIO_WATCH` (firmware 0.15.0,
    /// `protocol/tunnel.md` §11).
    RadioStats(RadioStats),
    /// Service → node: send `RADIO_STATS` for `seconds` (0: stop).
    RadioWatch {
        /// How long, unless asked again.
        seconds: u8,
    },
    /// Service → node: send `CAPTURE_STEP` for `seconds` (0: stop)
    /// (firmware 0.21.3, §11.1).
    CaptureStart {
        /// How long, unless asked again.
        seconds: u16,
    },
    /// Node → service: one step of a Bluetooth connection (§11.1).
    CaptureStep {
        /// How long ago it was, ms.
        ago_ms: u16,
        /// Steps before it that were lost.
        lost: u8,
        /// What `bytes` are (`web::capture`).
        kind: u8,
        /// Its first bytes; never a key.
        bytes: Vec<u8>,
    },
    /// Service → node: wake a Switch 2 (firmware 0.22.0, §24).
    Switch2Wake(Switch2Call),
    /// Node → service: how that went.
    Switch2WakeDone {
        /// 0 sent, 1 Bluetooth is off, 2 busy, 3 the radio refused.
        status: u8,
    },
    /// Node → service: a Switch 2 controller calls its console (§24).
    Switch2Heard {
        /// Who calls whom.
        call: Switch2Call,
        /// How well it was heard, dBm.
        rssi: i8,
    },
    /// Service → node: look for devices to pair for `seconds` (1–60; 0 is
    /// the node's default, 20) (firmware 0.10, §12).
    ScanStart {
        /// How long.
        seconds: u8,
    },
    /// Service → node: stop looking.
    ScanStop,
    /// Node → service: a device heard while looking.
    ScanResult(ScanResult),
    /// Node → service: the scan ended.
    ScanDone {
        /// 0 time up, 1 stopped, 2 Bluetooth off, 3 busy pairing.
        status: u8,
    },
    /// Service → node: pair this device.
    Pair {
        /// Classic or LE.
        transport: Transport,
        /// LE address type (0 for Classic).
        address_type: u8,
        /// The device's address.
        address: [u8; 6],
        /// It plays sound (§25).
        audio: bool,
    },
    /// Node → service: the sound a device takes (firmware 0.24.0, §25).
    AudioFormat(AudioFormat),
    /// Service → node: start or stop a device's sound.
    AudioPlay {
        /// The node's number for it.
        dev: u8,
        /// Start, or stop.
        playing: bool,
        /// Sound the node keeps waiting, ms.
        keep_ms: u16,
    },
    /// Service → node: one Bluetooth packet of sound.
    AudioData {
        /// The node's number for the device.
        dev: u8,
        /// One more each time.
        number: u16,
        /// How many frames, 1 to [`MAX_AUDIO_FRAMES`].
        frames: u8,
        /// The frames, all of one length.
        data: Vec<u8>,
    },
    /// Either way: how loud a device is, 0 to 127.
    AudioVolume {
        /// The node's number for it.
        dev: u8,
        /// How loud.
        volume: u8,
    },
    /// Node → service: how the sound goes.
    AudioStatus(AudioStatus),
    /// Service → node: call the headphones at `address`, paired there.
    AudioCall {
        /// Their address.
        address: [u8; 6],
    },
    /// Service → node: the headphones to listen for, instead of those before
    /// (firmware 0.29.0, §25). At most [`MAX_WATCHED`].
    AudioWatch(Vec<Watched>),
    /// Node → service: it heard one of those.
    AudioHeard {
        /// Their address, as in [`Watched`].
        address: [u8; 6],
        /// The signal, dBm.
        rssi: i8,
        /// Others play on that node.
        taken: bool,
    },
    /// Either way: a device's microphone. To the node, [`MicState::Opening`]
    /// opens it (firmware 0.28.0, §25).
    AudioMic {
        /// The node's number for it.
        dev: u8,
        /// How it is.
        state: MicState,
    },
    /// Either way, while the microphone is open: what it hears, or what the
    /// headphones play meanwhile.
    AudioVoice {
        /// The node's number for it.
        dev: u8,
        /// One more each time.
        number: u16,
        /// It was damaged on the air.
        damaged: bool,
        /// mSBC as the voice link carries it.
        data: [u8; VOICE_FRAME],
    },
    /// Service → node: about its receiver, for a node that is a Bluetooth
    /// controller (firmware 0.26.0, §27).
    PadSet(PadSet),
    /// Service → node: what such a node is to its receiver.
    PadIdentity(PadIdentity),
    /// Node → service: how it is with its receiver.
    PadStatus(PadLink),
    /// Either way: a report as it is.
    PadReport {
        /// 1 input (service → node), 2 output, 3 feature (node → service),
        /// or with [`PAD_ANSWER`] the answer to [`Message::PadAsk`].
        report_type: u8,
        /// Its bytes, the ID first if it has one; empty in an answer: there
        /// is no such report.
        report: Vec<u8>,
    },
    /// Node → service: the receiver wants this report.
    PadAsk {
        /// 1 input, 2 output, 3 feature.
        report_type: u8,
        /// Its ID.
        id: u8,
    },
    /// Service → node: pair or forget a TV box (firmware 0.25.0, §26).
    TvSet(TvSet),
    /// Service → node: what its TV box's remote holds.
    TvInput {
        /// Which, of [`tv_report`].
        report: u8,
        /// Its bytes, without the id.
        data: Vec<u8>,
    },
    /// Node → service: how it is with its TV box.
    TvStatus {
        /// How it is.
        state: TvState,
        /// The keyboard lights the box asks for, as in a keyboard's report.
        leds: u8,
    },
    /// Node → service: how a pairing is going.
    PairProgress {
        /// The device's address.
        address: [u8; 6],
        /// 1 connecting, 2 pairing, 3 reading the device, 4 connected.
        step: u8,
    },
    /// Node → service: the pairing needs the owner.
    PairPrompt {
        /// The device's address.
        address: [u8; 6],
        /// 1 type this passkey on the device, 2 confirm this number,
        /// 3 enter the device's passkey.
        kind: u8,
        /// The number to show (0 for kind 3).
        passkey: u32,
    },
    /// Service → node: the owner's answer to a `PAIR_PROMPT`.
    PairInput {
        /// The device's address.
        address: [u8; 6],
        /// 1 accept, 2 reject, 3 passkey.
        kind: u8,
        /// The passkey typed (kind 3), else 0.
        passkey: u32,
    },
    /// Node → service: how a pairing ended.
    PairResult {
        /// The device's address.
        address: [u8; 6],
        /// 0 paired, 1 not found, 2 timed out, 3 refused or wrong passkey,
        /// 4 busy, 5 Bluetooth off, 6 cancelled, 7 table full.
        status: u8,
    },
    /// Service → node: forget this device (and disconnect it).
    BondDelete {
        /// The device's address.
        address: [u8; 6],
    },
    /// Node → service: the answer to `BOND_DELETE`.
    BondDeleted {
        /// The device's address.
        address: [u8; 6],
        /// 0 forgotten, 1 wasn't paired.
        status: u8,
    },
    /// Service → node: send every bond.
    BondsGet,
    /// Node → service: one bond (after `BONDS_GET`, or after a pairing).
    BondRecord(BondRecord),
    /// Node → service: every bond was sent.
    BondsEnd {
        /// Records sent.
        count: u8,
    },
    /// Service → node: store this bond (replacing one for the same address).
    BondPush(BondRecord),
    /// Node → service: the answer to `BOND_PUSH`.
    BondPushed {
        /// The device's address.
        address: [u8; 6],
        /// 0 stored, 1 table full, 2 malformed.
        status: u8,
    },
    /// Either way (firmware 0.10, §13): node → service, every setting it
    /// has with its value; service → node, the settings to change and
    /// actions to do.
    NodeSettings(Vec<NodeSetting>),
    /// Service → node: what the players of its console hold (firmware
    /// 0.17.0, §23.1).
    ConsoleInput(Box<ConsoleInput>),
    /// Node → service: what of that it has (§23.2).
    ConsoleInputAck {
        /// The last state taken.
        number: u32,
        /// The newest state the console was shown; 0: none.
        shown: u32,
        /// When it was, µs on the node's clock.
        shown_at: u32,
    },
    /// Node → service: what the console asks of its controllers (firmware
    /// 0.18.0, §23.4).
    ConsoleOutput([ConsoleWants; CONSOLE_SLOTS]),
    /// Node → service: its console (§23.3).
    ConsoleStatus {
        /// Something has taken the controllers.
        attached: bool,
        /// It's asleep.
        asleep: bool,
        /// The controllers it asks for input, bit 0 the first.
        asked: u8,
    },
    /// Node → service: its identity, bond count and whether its keys are
    /// ready (firmware 0.10.1, §15).
    Identity(NodeIdentity),
    /// Service → node: send the identity you'd hand on.
    IdentityGet,
    /// Node → service: the answer to `IDENTITY_GET`; `None` while its keys
    /// aren't ready. KEYS: never log.
    IdentityRecord(Option<SharedIdentity>),
    /// Service → node: use this identity. KEYS: never log.
    IdentityPush(SharedIdentity),
    /// Node → service: the answer to `IDENTITY_PUSH`.
    IdentityPushed {
        /// 0 stored and applied, 1 stored (applies when Bluetooth is
        /// switched on), 2 malformed, 3 busy pairing.
        status: u8,
    },
    /// Service → node: ask for `SLOTS` (§20.4).
    SlotsGet,
    /// Node → service: the node's key slots (§20.4).
    Slots {
        /// The slot the link uses, or [`SLOT_USB`] over USB.
        link_slot: u8,
        /// All [`SLOT_COUNT`] slots, in order.
        slots: Box<[SlotInfo; SLOT_COUNT]>,
    },
    /// Service → node: fill a slot with keys (§20.4). KEYS: never log.
    SlotSet {
        /// The slot, 0 to 7.
        slot: u8,
        /// The link key and signing public key.
        keys: Box<SlotKeys>,
    },
    /// Service → node: disable a slot (§20.4).
    SlotDisable {
        /// The slot, 0 to 7.
        slot: u8,
    },
    /// Server ↔ server: one part of a cluster request or answer (§21.5):
    /// version u8, flags u8 (bit 0: more parts follow), then that part of a
    /// JSON object. MAY HOLD KEYS (slot fills, join codes, Wi-Fi
    /// passwords): never log `body`.
    Cluster {
        /// The sender's cluster version.
        version: u8,
        /// More parts of the same message follow.
        more: bool,
        /// This part of the JSON text.
        body: ShareBody,
    },
    /// Server ↔ server: one part of a sharing message (§21,
    /// `crate::share`): `SHARE_DIGEST`, `SHARE_INDEX`, `SHARE_FETCH` or
    /// `SHARE_CHANGES`. MAY HOLD SECRETS (shared pairings): never log `body`.
    Share {
        /// Which of the four, as its kind (`kind::SHARE_*`).
        kind: u8,
        /// The sender's sharing version.
        version: u8,
        /// More parts of the same message follow.
        more: bool,
        /// This part of the body.
        body: ShareBody,
    },
    /// Node → service: the answer to `SLOT_SET` or `SLOT_DISABLE` (§20.4).
    SlotResult {
        /// The slot asked about.
        slot: u8,
        /// 0 done, 1 to 7 as in §20.4.
        status: u8,
        /// The slot's counter after the change.
        counter: u32,
    },
    /// Service → node: who decides which node connects an LE device
    /// (firmware 0.11, §14): 0 the node (first come), 1 the service.
    Arbitration {
        /// 0 or 1.
        mode: u8,
    },
    /// Node → service: a bonded LE device is advertising (mode 1 only).
    AdvSeen {
        /// LE address type of `address` (the bond's identity address).
        address_type: u8,
        /// The device's identity address.
        address: [u8; 6],
        /// Signal, dBm.
        rssi: i8,
        /// 0 undirected, 1 directed to us, 2 Switch 2 wake-up.
        kind: u8,
        /// Bit 0: bonded on this node.
        flags: u8,
    },
    /// Service → node: connect this LE device.
    Connect {
        /// LE address type.
        address_type: u8,
        /// The identity address from `ADV_SEEN`.
        address: [u8; 6],
    },
    /// Node → service: a `CONNECT` didn't work.
    ConnectFailed {
        /// LE address type.
        address_type: u8,
        /// The device's address.
        address: [u8; 6],
        /// 1 timed out, 2 full, 3 Bluetooth off, 4 not bonded here, 5 busy
        /// pairing.
        status: u8,
    },
    /// Node → service: a Classic device's new link was too weak; the node
    /// dropped it and refuses it for `seconds`.
    LinkWeak {
        /// Classic (LE in later firmware).
        transport: Transport,
        /// The device's address.
        address: [u8; 6],
        /// The average reading, dBm.
        rssi: i8,
        /// How long it's refused.
        seconds: u8,
    },
    /// Node → service: the node let go of a device whose link stayed weak
    /// (experimental handoff); `DEV_DISCONNECTED` follows.
    Handoff {
        /// Classic or LE.
        transport: Transport,
        /// The device's address (an LE bond's identity address).
        address: [u8; 6],
        /// The average reading, dBm.
        rssi: i8,
        /// The node's cooldown for it.
        seconds: u8,
    },
    /// Service → node: the devices with their own choice for moving
    /// mid-session; the list replaces the node's last one whole (firmware
    /// 0.11.18, §14). At most [`MAX_HANDOFF_OVERRIDES`].
    HandoffOverrides(Vec<HandoffOverride>),
    /// Service → node over Wi-Fi: send input reports in numbered batches
    /// from now on, by UDP to this port if they get through (firmware
    /// 0.14.0, §22).
    InputOffer {
        /// The service's UDP port; 0: only over this link.
        port: u16,
    },
    /// Service → node: drop the link to this device but keep its pairing,
    /// so it connects again (firmware 0.11.1, §16).
    DevDrop {
        /// The device's address (an LE bond's identity address).
        address: [u8; 6],
    },
    /// Node → service: the answer to `DEV_DROP`.
    DevDropped {
        /// The device's address.
        address: [u8; 6],
        /// 0 dropped (`DEV_DISCONNECTED` follows), 1 not connected on this
        /// node.
        status: u8,
    },
    /// Node → service: a device that isn't paired there tries to connect;
    /// the owner is asked (firmware 0.11.10, §17).
    UnknownDevice(UnknownDevice),
    /// Service → node: the owner's answer to `UNKNOWN_DEVICE`.
    UnknownAnswer {
        /// The device's address.
        address: [u8; 6],
        /// Pair it (true), or refuse it.
        allow: bool,
    },
    /// A type this version doesn't know; kept so it can be logged (§4).
    Unknown {
        /// The frame's type.
        kind: u8,
        /// Its payload, untouched.
        payload: Vec<u8>,
    },
}

/// Why a payload couldn't be read or built.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MessageError {
    /// A received payload is shorter than its layout.
    #[error("type 0x{kind:02X} payload is {got} bytes, too short for its layout")]
    TooShort {
        /// The frame's type.
        kind: u8,
        /// The payload's length.
        got: usize,
    },
    /// A received payload breaks a limit of its layout (other than being
    /// short).
    #[error("type 0x{kind:02X} payload isn't valid: {reason}")]
    Malformed {
        /// The frame's type.
        kind: u8,
        /// Which limit.
        reason: &'static str,
    },
    /// A message to send breaks a limit of the protocol.
    #[error("can't send type 0x{kind:02X}: {reason}")]
    Invalid {
        /// The message's type.
        kind: u8,
        /// Which limit.
        reason: &'static str,
    },
}

/// Reads a payload field by field, failing on the first field that's missing.
struct Cursor<'a> {
    bytes: &'a [u8],
    kind: u8,
    payload_length: usize,
}

// =============================================================================
// Helpers
// =============================================================================

impl<'a> Cursor<'a> {
    fn too_short(&self) -> MessageError {
        MessageError::TooShort {
            kind: self.kind,
            got: self.payload_length,
        }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], MessageError> {
        let error = self.too_short();
        let (head, rest) = self.bytes.split_at_checked(count).ok_or(error)?;
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], MessageError> {
        let error = self.too_short();
        self.take(N)?.try_into().map_err(|_| error)
    }

    fn u8(&mut self) -> Result<u8, MessageError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, MessageError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, MessageError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// Everything left.
    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.bytes)
    }

    /// Everything left; at least one byte.
    fn rest_nonempty(&mut self) -> Result<Vec<u8>, MessageError> {
        if self.bytes.is_empty() {
            return Err(self.too_short());
        }
        Ok(std::mem::take(&mut self.bytes).to_vec())
    }
}

impl RadioStats {
    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        let mut stats = Self {
            listening: c.u8()? & 1 != 0,
            period_ms: c.u16()?,
            scan_interval: c.u16()?,
            scan_window: c.u16()?,
            adverts: c.u16()?,
            senders: c.u16()?,
            silence_ms: c.u16()?,
            events: c.u16()?,
            events_behind: c.u16()?,
            links: Vec::new(),
        };
        for _ in 0..c.u8()? {
            stats.links.push(RadioLink {
                dev: c.u8()?,
                map_kind: c.u8()?,
                interval: c.u16()?,
                packets_in: c.u16()?,
                packets_out: c.u16()?,
                bytes_in: c.u16()?,
                bytes_out: c.u16()?,
                map: c.array()?,
            });
        }
        Ok(stats)
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), MessageError> {
        let count = u8::try_from(self.links.len())
            .map_err(|_| invalid(kind::RADIO_STATS, "over 255 devices"))?;
        out.push(u8::from(self.listening));
        for value in [
            self.period_ms,
            self.scan_interval,
            self.scan_window,
            self.adverts,
            self.senders,
            self.silence_ms,
            self.events,
            self.events_behind,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.push(count);
        for link in &self.links {
            out.extend_from_slice(&[link.dev, link.map_kind]);
            for value in [
                link.interval,
                link.packets_in,
                link.packets_out,
                link.bytes_in,
                link.bytes_out,
            ] {
                out.extend_from_slice(&value.to_le_bytes());
            }
            out.extend_from_slice(&link.map);
        }
        Ok(())
    }
}

impl Transport {
    fn from_byte(byte: u8) -> Self {
        match byte {
            1 => Self::Classic,
            2 => Self::Le,
            other => Self::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::Classic => 1,
            Self::Le => 2,
            Self::Other(other) => other,
        }
    }
}

impl IdSource {
    fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Unknown,
            1 => Self::BluetoothSig,
            2 => Self::UsbIf,
            other => Self::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::BluetoothSig => 1,
            Self::UsbIf => 2,
            Self::Other(other) => other,
        }
    }
}

impl MicState {
    fn from_bytes(state: u8, reason: u8) -> Self {
        match state {
            1 => Self::Opening,
            2 => Self::Open,
            3 => Self::Refused(reason),
            _ => Self::Closed,
        }
    }

    fn to_bytes(self) -> [u8; 2] {
        match self {
            Self::Closed => [0, 0],
            Self::Opening => [1, 0],
            Self::Open => [2, 0],
            Self::Refused(reason) => [3, reason],
        }
    }

    /// Why it's refused, in words; `None` in any other state.
    #[must_use]
    pub fn why(self) -> Option<&'static str> {
        match self {
            Self::Refused(1) => Some("the node’s radio can’t carry it"),
            Self::Refused(2) => Some("the headphones don’t open one"),
            Self::Refused(3) => {
                Some("the headphones have only an older kind, which isn’t supported")
            }
            Self::Refused(4) => Some("the link to it broke off"),
            Self::Refused(_) => Some("the node can’t open it"),
            _ => None,
        }
    }
}

fn invalid(kind: u8, reason: &'static str) -> MessageError {
    MessageError::Invalid { kind, reason }
}

/// Frames of one length, 1 to [`MAX_AUDIO_FRAMES`] of them.
fn check_audio_frames(frames: u8, data: &[u8]) -> Result<(), MessageError> {
    let whole = (1..=MAX_AUDIO_FRAMES).contains(&frames)
        && !data.is_empty()
        && data.len() % usize::from(frames) == 0;
    whole
        .then_some(())
        .ok_or(invalid(kind::AUDIO_DATA, "frames of more than one length"))
}

impl WifiPassword {
    /// A password from its bytes (taken, not copied).
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Its length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it's empty (an open network).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Its text, to show an administrator or keep in a private file: `None`
    /// unless it's 8 to 63 printable ASCII characters, as WPA2 wants. Never
    /// log it.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        let fits = (8..=MAX_WIFI_PASSWORD).contains(&self.0.len())
            && self.0.iter().all(|b| (0x20..=0x7E).contains(b));
        std::str::from_utf8(&self.0).ok().filter(|_| fits)
    }
}

impl fmt::Debug for WifiPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WifiPassword(..)")
    }
}

impl Drop for WifiPassword {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

impl BondRecord {
    /// A record from its bytes (taken, not copied): `None` unless it has
    /// the prefix and some key data, and is at most [`MAX_BOND_RECORD`]
    /// bytes. The bytes are zeroed if refused.
    #[must_use]
    pub fn new(mut bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() > BOND_PREFIX && bytes.len() <= MAX_BOND_RECORD {
            Some(Self(bytes))
        } else {
            bytes.fill(0);
            std::hint::black_box(&mut bytes);
            None
        }
    }

    /// Classic or LE.
    #[must_use]
    pub fn transport(&self) -> Transport {
        Transport::from_byte(self.0[0])
    }

    /// LE address type (0 for Classic).
    #[must_use]
    pub fn address_type(&self) -> u8 {
        self.0[1]
    }

    /// The device's address, most significant byte first.
    #[must_use]
    pub fn address(&self) -> [u8; 6] {
        let mut address = [0; 6];
        address.copy_from_slice(&self.0[2..BOND_PREFIX]);
        address
    }

    /// The whole record, keys included: only for sending it on or storing
    /// it in the secrets folder.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Its length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always false (a record has at least its prefix); for clippy.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for BondRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let a = self.address();
        write!(
            f,
            "BondRecord({:?} {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}, ..)",
            self.transport(),
            a[0],
            a[1],
            a[2],
            a[3],
            a[4],
            a[5]
        )
    }
}

impl Drop for BondRecord {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

impl SharedIdentity {
    /// An identity from its 38 bytes (address, IR, ER).
    #[must_use]
    pub fn from_bytes(bytes: [u8; IDENTITY_LEN]) -> Self {
        Self(bytes)
    }

    /// An identity from the start of `bytes`: `None` if there are fewer
    /// than 38, or the address is all zeros.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let mut array = [0; IDENTITY_LEN];
        array.copy_from_slice(bytes.get(..IDENTITY_LEN)?);
        let identity = Self(array);
        array.fill(0);
        std::hint::black_box(&mut array);
        (identity.address() != [0; 6]).then_some(identity)
    }

    /// The shared address, most significant byte first.
    #[must_use]
    pub fn address(&self) -> [u8; 6] {
        let mut address = [0; 6];
        address.copy_from_slice(&self.0[..6]);
        address
    }

    /// The whole identity, keys included: only for sending it to a node or
    /// storing it in the secrets folder.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; IDENTITY_LEN] {
        &self.0
    }
}

impl fmt::Debug for SharedIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let a = self.address();
        write!(
            f,
            "SharedIdentity({:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}, ..)",
            a[0], a[1], a[2], a[3], a[4], a[5]
        )
    }
}

impl Drop for SharedIdentity {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

impl Transport {
    /// The transport byte (`TUNNEL_TRANSPORT_*`).
    #[must_use]
    pub fn byte(self) -> u8 {
        self.to_byte()
    }
}

impl ConsoleInput {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.number.to_le_bytes());
        let used = (0..CONSOLE_SLOTS).filter(|&i| self.slots[i].is_some());
        out.push(used.fold(0, |all, i| all | 1 << i));
        for pad in self.slots.iter().flatten() {
            // The triggers come after how it moves.
            let motion = pad
                .motion
                .or_else(|| pad.triggers.map(|_| PadMotion::default()));
            let mouse = pad.mouse.filter(|_| pad.triggers.is_some());
            let length = match (motion, pad.triggers) {
                _ if mouse.is_some() => CONSOLE_SLOT_MOUSE,
                (_, Some(_)) => CONSOLE_SLOT_TRIGGERS,
                (Some(_), None) => CONSOLE_SLOT_MOTION,
                (None, None) => CONSOLE_SLOT,
            };
            out.push(u8::try_from(length).unwrap_or(u8::MAX));
            out.extend_from_slice(&pad.buttons.to_le_bytes()[..3]);
            for stick in [pad.left_x, pad.left_y, pad.right_x, pad.right_y] {
                out.extend_from_slice(&stick.to_le_bytes());
            }
            if let Some(motion) = motion {
                for value in motion.accel.iter().chain(&motion.gyro) {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            }
            out.extend_from_slice(pad.triggers.as_ref().map_or(&[], |t| t));
            if let Some(mouse) = mouse {
                out.extend_from_slice(&mouse.x.to_le_bytes());
                out.extend_from_slice(&mouse.y.to_le_bytes());
                out.push(mouse.wheel);
            }
        }
        for change in &self.changes {
            out.extend_from_slice(&change.behind.to_le_bytes());
            out.push(change.slot);
            out.extend_from_slice(&change.buttons.to_le_bytes()[..3]);
        }
    }

    fn decode(c: &mut Cursor<'_>) -> Result<Self, MessageError> {
        let wide = |b: [u8; 3]| u32::from_le_bytes([b[0], b[1], b[2], 0]);
        let mut input = Self {
            number: c.u32()?,
            ..Self::default()
        };
        let used = c.u8()?;
        if used >> CONSOLE_SLOTS != 0 {
            return Err(invalid(kind::CONSOLE_INPUT, "more than 4 slots"));
        }
        for (i, slot) in input.slots.iter_mut().enumerate() {
            if used >> i & 1 == 0 {
                continue;
            }
            let length = usize::from(c.u8()?);
            if length < CONSOLE_SLOT {
                return Err(invalid(kind::CONSOLE_INPUT, "a slot cut short"));
            }
            let mut pad = PadState {
                buttons: wide(c.array()?),
                left_x: c.u16()?,
                left_y: c.u16()?,
                right_x: c.u16()?,
                right_y: c.u16()?,
                motion: None,
                triggers: None,
                mouse: None,
            };
            let mut more = length - CONSOLE_SLOT;
            if length >= CONSOLE_SLOT_MOTION {
                let mut motion = PadMotion::default();
                for value in motion.accel.iter_mut().chain(&mut motion.gyro) {
                    *value = i16::from_le_bytes(c.array()?);
                }
                pad.motion = Some(motion);
                more = length - CONSOLE_SLOT_MOTION;
            }
            if length >= CONSOLE_SLOT_TRIGGERS {
                pad.triggers = Some(c.array()?);
                more = length - CONSOLE_SLOT_TRIGGERS;
            }
            if length >= CONSOLE_SLOT_MOUSE {
                pad.mouse = Some(MouseTotal {
                    x: c.u16()?,
                    y: c.u16()?,
                    wheel: c.u8()?,
                });
                more = length - CONSOLE_SLOT_MOUSE;
            }
            c.take(more)?;
            *slot = Some(pad);
        }
        while !c.bytes.is_empty() {
            input.changes.push(ConsoleChange {
                behind: c.u16()?,
                slot: c.u8()?,
                buttons: wide(c.array()?),
            });
        }
        Ok(input)
    }
}

impl NodeSetting {
    /// A setting with a one-byte value.
    #[must_use]
    pub fn byte(key: u8, value: u8) -> Self {
        Self {
            key,
            value: vec![value],
        }
    }

    /// The room name for a node's own page (`setting::ROOM_NAME`): `name`
    /// without NULs, cut to [`MAX_ROOM_NAME`] bytes where a character
    /// starts, and without spaces left at the end by the cut.
    #[must_use]
    pub fn room_name(name: &str) -> Self {
        let name: String = name.chars().filter(|c| *c != '\0').collect();
        let mut end = name.len().min(MAX_ROOM_NAME);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        Self {
            key: setting::ROOM_NAME,
            value: name[..end].trim_end().as_bytes().to_vec(),
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Message {
    /// The message's type number.
    #[must_use]
    pub fn kind(&self) -> u8 {
        match self {
            Self::Hello(_) => kind::HELLO,
            Self::Sync => kind::SYNC,
            Self::DevConnected(_) => kind::DEV_CONNECTED,
            Self::DevDisconnected { .. } => kind::DEV_DISCONNECTED,
            Self::InputReport { .. } => kind::INPUT_REPORT,
            Self::OutputReport { .. } => kind::OUTPUT_REPORT,
            Self::GetReport { .. } => kind::GET_REPORT,
            Self::ReportReply { .. } => kind::REPORT_REPLY,
            Self::Ping { .. } => kind::PING,
            Self::Pong { .. } => kind::PONG,
            Self::Log { .. } => kind::LOG,
            Self::Error { .. } => kind::ERROR,
            Self::NetSetup { .. } => kind::NET_SETUP,
            Self::NetSetupDone { .. } => kind::NET_SETUP_DONE,
            Self::WifiSetup { .. } => kind::WIFI_SETUP,
            Self::WifiSetupDone { .. } => kind::WIFI_SETUP_DONE,
            Self::WifiStatus(_) => kind::WIFI_STATUS,
            Self::WifiScan => kind::WIFI_SCAN,
            Self::WifiChange { .. } => kind::WIFI_CHANGE,
            Self::WifiChangeState { .. } => kind::WIFI_CHANGE_STATE,
            Self::SetupNetworkGet => kind::SETUP_NETWORK_GET,
            Self::SetupNetwork { .. } => kind::SETUP_NETWORK,
            Self::WifiScanResult { .. } => kind::WIFI_SCAN_RESULT,
            Self::UpdateBegin { .. } => kind::UPDATE_BEGIN,
            Self::UpdateReady { .. } => kind::UPDATE_READY,
            Self::UpdateData { .. } => kind::UPDATE_DATA,
            Self::UpdateAck { .. } => kind::UPDATE_ACK,
            Self::UpdateEnd => kind::UPDATE_END,
            Self::UpdateDone { .. } => kind::UPDATE_DONE,
            Self::BluetoothSet { .. } => kind::BLUETOOTH_SET,
            Self::BluetoothState { .. } => kind::BLUETOOTH_STATE,
            Self::LinkQuality { .. } => kind::LINK_QUALITY,
            Self::RadioStats(_) => kind::RADIO_STATS,
            Self::RadioWatch { .. } => kind::RADIO_WATCH,
            Self::CaptureStart { .. } => kind::CAPTURE_START,
            Self::CaptureStep { .. } => kind::CAPTURE_STEP,
            Self::NodeBoard { .. } => kind::NODE_BOARD,
            Self::ScanStart { .. } => kind::SCAN_START,
            Self::ScanStop => kind::SCAN_STOP,
            Self::ScanResult(_) => kind::SCAN_RESULT,
            Self::ScanDone { .. } => kind::SCAN_DONE,
            Self::Pair { .. } => kind::PAIR,
            Self::AudioFormat(_) => kind::AUDIO_FORMAT,
            Self::AudioPlay { .. } => kind::AUDIO_PLAY,
            Self::AudioData { .. } => kind::AUDIO_DATA,
            Self::AudioVolume { .. } => kind::AUDIO_VOLUME,
            Self::AudioStatus(_) => kind::AUDIO_STATUS,
            Self::AudioCall { .. } => kind::AUDIO_CALL,
            Self::AudioWatch(_) => kind::AUDIO_WATCH,
            Self::AudioHeard { .. } => kind::AUDIO_HEARD,
            Self::AudioMic { .. } => kind::AUDIO_MIC,
            Self::AudioVoice { .. } => kind::AUDIO_VOICE,
            Self::PadSet(_) => kind::PAD_SET,
            Self::PadIdentity(_) => kind::PAD_IDENTITY,
            Self::PadStatus(_) => kind::PAD_STATUS,
            Self::PadReport { .. } => kind::PAD_REPORT,
            Self::PadAsk { .. } => kind::PAD_ASK,
            Self::TvSet(_) => kind::TV_SET,
            Self::TvInput { .. } => kind::TV_INPUT,
            Self::TvStatus { .. } => kind::TV_STATUS,
            Self::PairProgress { .. } => kind::PAIR_PROGRESS,
            Self::PairPrompt { .. } => kind::PAIR_PROMPT,
            Self::PairInput { .. } => kind::PAIR_INPUT,
            Self::PairResult { .. } => kind::PAIR_RESULT,
            Self::BondDelete { .. } => kind::BOND_DELETE,
            Self::BondDeleted { .. } => kind::BOND_DELETED,
            Self::BondsGet => kind::BONDS_GET,
            Self::BondRecord(_) => kind::BOND_RECORD,
            Self::BondsEnd { .. } => kind::BONDS_END,
            Self::BondPush(_) => kind::BOND_PUSH,
            Self::BondPushed { .. } => kind::BOND_PUSHED,
            Self::NodeSettings(_) => kind::NODE_SETTINGS,
            Self::ConsoleInput(_) => kind::CONSOLE_INPUT,
            Self::ConsoleInputAck { .. } => kind::CONSOLE_INPUT_ACK,
            Self::ConsoleOutput(_) => kind::CONSOLE_OUTPUT,
            Self::ConsoleStatus { .. } => kind::CONSOLE_STATUS,
            Self::Switch2Wake(_) => kind::SWITCH2_WAKE,
            Self::Switch2WakeDone { .. } => kind::SWITCH2_WAKE_DONE,
            Self::Switch2Heard { .. } => kind::SWITCH2_HEARD,
            Self::Arbitration { .. } => kind::ARBITRATION,
            Self::AdvSeen { .. } => kind::ADV_SEEN,
            Self::Connect { .. } => kind::CONNECT,
            Self::ConnectFailed { .. } => kind::CONNECT_FAILED,
            Self::LinkWeak { .. } => kind::LINK_WEAK,
            Self::Handoff { .. } => kind::HANDOFF,
            Self::HandoffOverrides(_) => kind::HANDOFF_OVERRIDES,
            Self::InputOffer { .. } => kind::INPUT_OFFER,
            Self::Identity(_) => kind::IDENTITY,
            Self::IdentityGet => kind::IDENTITY_GET,
            Self::IdentityRecord(_) => kind::IDENTITY_RECORD,
            Self::IdentityPush(_) => kind::IDENTITY_PUSH,
            Self::IdentityPushed { .. } => kind::IDENTITY_PUSHED,
            Self::SlotsGet => kind::SLOTS_GET,
            Self::Slots { .. } => kind::SLOTS,
            Self::SlotSet { .. } => kind::SLOT_SET,
            Self::SlotDisable { .. } => kind::SLOT_DISABLE,
            Self::SlotResult { .. } => kind::SLOT_RESULT,
            Self::Share { kind, .. } => *kind,
            Self::Cluster { .. } => kind::CLUSTER,
            Self::DevDrop { .. } => kind::DEV_DROP,
            Self::DevDropped { .. } => kind::DEV_DROPPED,
            Self::UnknownDevice(_) => kind::UNKNOWN_DEVICE,
            Self::UnknownAnswer { .. } => kind::UNKNOWN_ANSWER,
            Self::Unknown { kind, .. } => *kind,
        }
    }

    /// Reads a received frame's payload.
    ///
    /// # Errors
    ///
    /// [`MessageError::TooShort`] if the payload is shorter than the type's
    /// layout.
    pub fn decode(kind: u8, payload: &[u8]) -> Result<Self, MessageError> {
        let mut c = Cursor {
            bytes: payload,
            kind,
            payload_length: payload.len(),
        };
        Ok(match kind {
            kind::HELLO => Self::Hello(Hello {
                protocol_version: c.u16()?,
                firmware: c.array()?,
                max_devices: c.u8()?,
                max_payload: c.u16()?,
            }),
            kind::SYNC => Self::Sync,
            kind::DEV_CONNECTED => {
                let dev = c.u8()?;
                let transport = Transport::from_byte(c.u8()?);
                let address_type = c.u8()?;
                let address = c.array()?;
                let id_source = IdSource::from_byte(c.u8()?);
                let vendor_id = c.u16()?;
                let product_id = c.u16()?;
                let version = c.u16()?;
                let name_length = usize::from(c.u8()?);
                let name = String::from_utf8_lossy(c.take(name_length)?).into_owned();
                let descriptor_length = usize::from(c.u16()?);
                if descriptor_length == 0 {
                    return Err(c.too_short());
                }
                let descriptor = c.take(descriptor_length)?.to_vec();
                Self::DevConnected(DevConnected {
                    dev,
                    transport,
                    address_type,
                    address,
                    id_source,
                    vendor_id,
                    product_id,
                    version,
                    name,
                    descriptor,
                })
            }
            kind::DEV_DISCONNECTED => Self::DevDisconnected {
                dev: c.u8()?,
                reason: c.u8()?,
            },
            kind::INPUT_REPORT => Self::InputReport {
                dev: c.u8()?,
                report: c.rest_nonempty()?,
            },
            kind::OUTPUT_REPORT => Self::OutputReport {
                dev: c.u8()?,
                report_type: c.u8()?,
                report: c.rest_nonempty()?,
            },
            kind::GET_REPORT => Self::GetReport {
                dev: c.u8()?,
                report_type: c.u8()?,
                report_id: c.u8()?,
                request: c.u16()?,
            },
            kind::REPORT_REPLY => {
                let dev = c.u8()?;
                let request = c.u16()?;
                let status = ReplyStatus::from_byte(c.u8()?);
                let report_type = c.u8()?;
                let report = if status == ReplyStatus::Ok {
                    c.bytes.to_vec()
                } else {
                    Vec::new()
                };
                Self::ReportReply {
                    dev,
                    request,
                    status,
                    report_type,
                    report,
                }
            }
            kind::PING => Self::Ping { cookie: c.u32()? },
            kind::PONG => Self::Pong {
                cookie: c.u32()?,
                ping_time: c.u32()?,
            },
            kind::LOG => Self::Log {
                level: c.u8()?,
                text: String::from_utf8_lossy(c.bytes).into_owned(),
            },
            kind::ERROR => Self::Error {
                code: c.u8()?,
                frame_type: c.u8()?,
                frame_seq: c.u16()?,
            },
            kind::NET_SETUP => Self::NetSetup {
                key: NodeKey::from_bytes(c.array::<KEY_LEN>()?),
                address: Ipv4Addr::from(c.array::<4>()?),
                port: c.u16()?,
                slot: if c.bytes.is_empty() {
                    None
                } else {
                    Some(NetSetupSlot {
                        slot: c.u8()?,
                        signing_key: Box::new(c.array()?),
                    })
                },
            },
            kind::NET_SETUP_DONE => Self::NetSetupDone { status: c.u8()? },
            kind::WIFI_SETUP => {
                let ssid_length = usize::from(c.u8()?);
                let ssid = c.take(ssid_length)?.to_vec();
                let password_length = usize::from(c.u8()?);
                let password = WifiPassword::new(c.take(password_length)?.to_vec());
                Self::WifiSetup { ssid, password }
            }
            kind::WIFI_SETUP_DONE => Self::WifiSetupDone { status: c.u8()? },
            kind::WIFI_STATUS => {
                let configured = c.u8()? != 0;
                let link_status = i8::from_le_bytes([c.u8()?]);
                let rssi = i8::from_le_bytes([c.u8()?]);
                let ipv4 = Ipv4Addr::from(c.array::<4>()?);
                let net = c.u8()?;
                let ssid_length = usize::from(c.u8()?);
                let ssid = String::from_utf8_lossy(c.take(ssid_length)?).into_owned();
                Self::WifiStatus(WifiStatus {
                    configured,
                    link_status,
                    rssi,
                    ipv4,
                    net,
                    ssid,
                    channel: c.u8().unwrap_or(0),
                })
            }
            kind::WIFI_SCAN => Self::WifiScan,
            kind::WIFI_CHANGE => {
                let id = c.u32()?;
                let test = c.u8()? & 0x01 != 0;
                let ssid_length = usize::from(c.u8()?);
                let ssid = c.take(ssid_length)?.to_vec();
                let password_length = usize::from(c.u8()?);
                let password = WifiPassword::new(c.take(password_length)?.to_vec());
                Self::WifiChange {
                    id,
                    test,
                    ssid,
                    password,
                }
            }
            kind::WIFI_CHANGE_STATE => Self::WifiChangeState {
                id: c.u32()?,
                state: c.u8()?,
                why: i8::from_le_bytes([c.u8()?]),
            },
            kind::SETUP_NETWORK_GET => Self::SetupNetworkGet,
            kind::SETUP_NETWORK => {
                let ssid_length = usize::from(c.u8()?);
                let ssid = String::from_utf8_lossy(c.take(ssid_length)?).into_owned();
                let password_length = usize::from(c.u8()?);
                let password = WifiPassword::new(c.take(password_length)?.to_vec());
                Self::SetupNetwork { ssid, password }
            }
            kind::WIFI_SCAN_RESULT => {
                let status = c.u8()?;
                let count = usize::from(c.u8()?);
                let mut networks = Vec::with_capacity(count.min(MAX_SCAN_NETWORKS));
                for _ in 0..count {
                    let rssi = i8::from_le_bytes([c.u8()?]);
                    let secured = c.u8()? != 0;
                    let channel = c.u8()?;
                    let ssid_length = usize::from(c.u8()?);
                    let ssid = String::from_utf8_lossy(c.take(ssid_length)?).into_owned();
                    networks.push(WifiNetwork {
                        ssid,
                        rssi,
                        secured,
                        channel,
                    });
                }
                Self::WifiScanResult { status, networks }
            }
            kind::UPDATE_BEGIN => Self::UpdateBegin {
                size: c.u32()?,
                sha256: c.array()?,
                version: c.array()?,
                signature: if c.bytes.is_empty() {
                    None
                } else {
                    Some(c.array()?)
                },
                older: if c.bytes.is_empty() {
                    false
                } else {
                    c.u8()? & 0x01 != 0
                },
                slot: if c.bytes.is_empty() {
                    None
                } else {
                    Some(c.u8()?)
                },
            },
            kind::UPDATE_READY => Self::UpdateReady {
                status: c.u8()?,
                chunk: c.u16()?,
            },
            kind::UPDATE_DATA => Self::UpdateData {
                offset: c.u32()?,
                data: c.rest_nonempty()?,
            },
            kind::UPDATE_ACK => Self::UpdateAck {
                offset: c.u32()?,
                status: c.u8()?,
            },
            kind::UPDATE_END => Self::UpdateEnd,
            kind::UPDATE_DONE => Self::UpdateDone { status: c.u8()? },
            kind::BLUETOOTH_SET => Self::BluetoothSet {
                enabled: c.u8()? != 0,
            },
            kind::BLUETOOTH_STATE => Self::BluetoothState {
                enabled: c.u8()? != 0,
            },
            kind::NODE_BOARD => {
                let features = c.u8()?;
                let length = c.u8()?;
                if usize::from(length) > MAX_NAME {
                    return Err(invalid(kind, "board name over 64 bytes"));
                }
                let board = String::from_utf8_lossy(c.take(usize::from(length))?).into_owned();
                let serial = if c.bytes.is_empty() {
                    None
                } else {
                    let length = c.u8()?;
                    if usize::from(length) > MAX_NODE_SERIAL {
                        return Err(invalid(kind, "serial number over 32 bytes"));
                    }
                    let text = String::from_utf8_lossy(c.take(usize::from(length))?).into_owned();
                    // Only plain names: it becomes a file name and a key.
                    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        return Err(invalid(kind, "serial number not letters and digits"));
                    }
                    Some(text)
                };
                Self::NodeBoard {
                    features,
                    board,
                    serial,
                }
            }
            kind::LINK_QUALITY => Self::LinkQuality {
                dev: c.u8()?,
                rssi: i8::from_le_bytes([c.u8()?]),
            },
            kind::RADIO_STATS => Self::RadioStats(RadioStats::decode(&mut c)?),
            kind::RADIO_WATCH => Self::RadioWatch { seconds: c.u8()? },
            kind::CAPTURE_START => Self::CaptureStart { seconds: c.u16()? },
            kind::SWITCH2_WAKE => Self::Switch2Wake(Switch2Call::decode(&mut c)?),
            kind::SWITCH2_WAKE_DONE => Self::Switch2WakeDone { status: c.u8()? },
            kind::SWITCH2_HEARD => Self::Switch2Heard {
                call: Switch2Call::decode(&mut c)?,
                rssi: i8::from_le_bytes([c.u8()?]),
            },
            kind::CAPTURE_STEP => Self::CaptureStep {
                ago_ms: c.u16()?,
                lost: c.u8()?,
                kind: c.u8()?,
                bytes: c.rest_nonempty()?,
            },
            kind::SCAN_START => Self::ScanStart { seconds: c.u8()? },
            kind::SCAN_STOP => Self::ScanStop,
            kind::SCAN_RESULT => {
                let transport = Transport::from_byte(c.u8()?);
                let address_type = c.u8()?;
                let address = c.array()?;
                let rssi = i8::from_le_bytes([c.u8()?]);
                let [a, b, d] = c.array::<3>()?;
                let class_of_device = u32::from_le_bytes([a, b, d, 0]);
                let appearance = c.u16()?;
                let flags = c.u8()?;
                let name_length = usize::from(c.u8()?);
                let name = String::from_utf8_lossy(c.take(name_length)?).into_owned();
                Self::ScanResult(ScanResult {
                    transport,
                    address_type,
                    address,
                    rssi,
                    class_of_device,
                    appearance,
                    flags,
                    name,
                })
            }
            kind::SCAN_DONE => Self::ScanDone { status: c.u8()? },
            kind::PAIR => Self::Pair {
                transport: Transport::from_byte(c.u8()?),
                address_type: c.u8()?,
                address: c.array()?,
                audio: c.bytes.first().is_some_and(|flags| flags & PAIR_AUDIO != 0),
            },
            kind::AUDIO_FORMAT => Self::AudioFormat(AudioFormat::decode(&mut c)?),
            kind::AUDIO_PLAY => Self::AudioPlay {
                dev: c.u8()?,
                playing: c.u8()? != 0,
                keep_ms: c.u16()?,
            },
            kind::AUDIO_DATA => {
                let (dev, number, frames) = (c.u8()?, c.u16()?, c.u8()?);
                let data = c.rest_nonempty()?;
                check_audio_frames(frames, &data)?;
                Self::AudioData {
                    dev,
                    number,
                    frames,
                    data,
                }
            }
            kind::AUDIO_VOLUME => Self::AudioVolume {
                dev: c.u8()?,
                volume: c.u8()?.min(127),
            },
            kind::AUDIO_STATUS => Self::AudioStatus(AudioStatus::decode(&mut c)?),
            kind::AUDIO_CALL => Self::AudioCall {
                address: c.array()?,
            },
            kind::AUDIO_WATCH => {
                let count = c.u8()?;
                let mut list = Vec::new();
                for _ in 0..count {
                    let (address, length) = (c.array()?, c.u8()?);
                    let name = c.take(usize::from(length))?.to_vec();
                    list.push(Watched { address, name });
                }
                Self::AudioWatch(list)
            }
            kind::AUDIO_HEARD => Self::AudioHeard {
                address: c.array()?,
                rssi: i8::from_le_bytes([c.u8()?]),
                taken: c.u8()? != 0,
            },
            kind::AUDIO_MIC => Self::AudioMic {
                dev: c.u8()?,
                state: MicState::from_bytes(c.u8()?, c.u8()?),
            },
            kind::AUDIO_VOICE => Self::AudioVoice {
                dev: c.u8()?,
                number: c.u16()?,
                damaged: c.u8()? != 0,
                data: c.array()?,
            },
            kind::PAD_SET => Self::PadSet(match c.u8()? {
                1 => PadSet::Pair(c.u16()?),
                2 => PadSet::StopPairing,
                3 => PadSet::Forget,
                4 => PadSet::Call,
                5 => PadSet::Leave,
                _ => return Err(invalid(kind, "unknown action")),
            }),
            kind::PAD_IDENTITY => Self::PadIdentity(match c.u8()? {
                0 => PadIdentity::Converted,
                1 => PadIdentity::AsIs(Box::new(PadDevice::decode(&mut c)?)),
                _ => return Err(invalid(kind, "unknown kind")),
            }),
            kind::PAD_STATUS => {
                Self::PadStatus(PadLink::of(c.u8()?).ok_or(invalid(kind, "unknown state"))?)
            }
            kind::PAD_REPORT => Self::PadReport {
                report_type: c.u8()?,
                report: c.rest().to_vec(),
            },
            kind::PAD_ASK => Self::PadAsk {
                report_type: c.u8()?,
                id: c.u8()?,
            },
            kind::TV_SET => Self::TvSet(match c.u8()? {
                1 => TvSet::Pair {
                    seconds: c.u16()?,
                    name: String::from_utf8_lossy(&c.rest_nonempty()?).into_owned(),
                },
                2 => TvSet::StopPairing,
                3 => TvSet::Forget,
                _ => return Err(invalid(kind, "unknown action")),
            }),
            kind::TV_INPUT => {
                let (report, data) = (c.u8()?, c.rest_nonempty()?);
                if tv_report::length(report) != Some(data.len()) {
                    return Err(invalid(kind, "not a report"));
                }
                Self::TvInput { report, data }
            }
            kind::TV_STATUS => Self::TvStatus {
                state: TvState::of(c.u8()?).ok_or(invalid(kind, "unknown state"))?,
                leds: c.u8()?,
            },
            kind::PAIR_PROGRESS => Self::PairProgress {
                address: c.array()?,
                step: c.u8()?,
            },
            kind::PAIR_PROMPT => Self::PairPrompt {
                address: c.array()?,
                kind: c.u8()?,
                passkey: c.u32()?,
            },
            kind::PAIR_INPUT => Self::PairInput {
                address: c.array()?,
                kind: c.u8()?,
                passkey: c.u32()?,
            },
            kind::PAIR_RESULT => Self::PairResult {
                address: c.array()?,
                status: c.u8()?,
            },
            kind::BOND_DELETE => Self::BondDelete {
                address: c.array()?,
            },
            kind::BOND_DELETED => Self::BondDeleted {
                address: c.array()?,
                status: c.u8()?,
            },
            kind::BONDS_GET => Self::BondsGet,
            kind::BOND_RECORD | kind::BOND_PUSH => {
                // Opaque: the whole payload is the record, so a longer one
                // from later firmware is kept as it is.
                if payload.len() <= BOND_PREFIX {
                    return Err(c.too_short());
                }
                let record = BondRecord::new(payload.to_vec()).ok_or(MessageError::Malformed {
                    kind,
                    reason: "bond record over 256 bytes",
                })?;
                if kind == kind::BOND_RECORD {
                    Self::BondRecord(record)
                } else {
                    Self::BondPush(record)
                }
            }
            kind::BONDS_END => Self::BondsEnd { count: c.u8()? },
            kind::BOND_PUSHED => Self::BondPushed {
                address: c.array()?,
                status: c.u8()?,
            },
            kind::NODE_SETTINGS => {
                let mut settings = Vec::new();
                while !c.bytes.is_empty() {
                    let key = c.u8()?;
                    let length = usize::from(c.u8()?);
                    let value = c.take(length)?.to_vec();
                    settings.push(NodeSetting { key, value });
                }
                Self::NodeSettings(settings)
            }
            kind::CONSOLE_INPUT => Self::ConsoleInput(Box::new(ConsoleInput::decode(&mut c)?)),
            kind::CONSOLE_INPUT_ACK => Self::ConsoleInputAck {
                number: c.u32()?,
                shown: c.u32()?,
                shown_at: c.u32()?,
            },
            kind::CONSOLE_OUTPUT => {
                let length = usize::from(c.u8()?);
                if length < CONSOLE_OUTPUT_SLOT {
                    return Err(invalid(kind::CONSOLE_OUTPUT, "a slot cut short"));
                }
                let mut slots = [ConsoleWants::default(); CONSOLE_SLOTS];
                for slot in &mut slots {
                    *slot = ConsoleWants {
                        rumble: c.array()?,
                        lights: c.u8()?,
                        motors: [0; 2],
                    };
                    let mut more = length - CONSOLE_OUTPUT_SLOT;
                    if length >= CONSOLE_OUTPUT_SLOT_MOTORS {
                        slot.motors = c.array()?;
                        more = length - CONSOLE_OUTPUT_SLOT_MOTORS;
                    }
                    c.take(more)?;
                }
                Self::ConsoleOutput(slots)
            }
            kind::CONSOLE_STATUS => {
                let flags = c.u8()?;
                Self::ConsoleStatus {
                    attached: flags & 1 != 0,
                    asleep: flags & 2 != 0,
                    asked: c.u8()?,
                }
            }
            kind::ARBITRATION => Self::Arbitration { mode: c.u8()? },
            kind::ADV_SEEN => Self::AdvSeen {
                address_type: c.u8()?,
                address: c.array()?,
                rssi: i8::from_le_bytes([c.u8()?]),
                kind: c.u8()?,
                flags: c.u8()?,
            },
            kind::CONNECT => Self::Connect {
                address_type: c.u8()?,
                address: c.array()?,
            },
            kind::CONNECT_FAILED => Self::ConnectFailed {
                address_type: c.u8()?,
                address: c.array()?,
                status: c.u8()?,
            },
            kind::LINK_WEAK | kind::HANDOFF => {
                let transport = Transport::from_byte(c.u8()?);
                let address = c.array()?;
                let rssi = i8::from_le_bytes([c.u8()?]);
                let seconds = c.u8()?;
                if kind == kind::LINK_WEAK {
                    Self::LinkWeak {
                        transport,
                        address,
                        rssi,
                        seconds,
                    }
                } else {
                    Self::Handoff {
                        transport,
                        address,
                        rssi,
                        seconds,
                    }
                }
            }
            kind::INPUT_OFFER => Self::InputOffer { port: c.u16()? },
            kind::HANDOFF_OVERRIDES => {
                let count = usize::from(c.u8()?);
                if count > MAX_HANDOFF_OVERRIDES {
                    return Err(MessageError::Malformed {
                        kind,
                        reason: "more than 32 devices",
                    });
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    entries.push(HandoffOverride {
                        address: c.array()?,
                        choice: c.u8()?,
                    });
                }
                Self::HandoffOverrides(entries)
            }
            kind::IDENTITY => Self::Identity(NodeIdentity {
                active: c.array()?,
                factory: c.array()?,
                flags: c.u8()?,
                bonds: c.u8()?,
            }),
            kind::IDENTITY_GET => Self::IdentityGet,
            kind::IDENTITY_RECORD | kind::IDENTITY_PUSH => {
                // Empty is a record while the keys aren't ready; anything
                // else must hold a whole identity (longer is kept as 38).
                let identity = if payload.is_empty() && kind == kind::IDENTITY_RECORD {
                    None
                } else {
                    if payload.len() < IDENTITY_LEN {
                        return Err(c.too_short());
                    }
                    Some(
                        SharedIdentity::from_slice(payload).ok_or(MessageError::Malformed {
                            kind,
                            reason: "all-zero identity address",
                        })?,
                    )
                };
                match identity {
                    Some(identity) if kind == kind::IDENTITY_PUSH => Self::IdentityPush(identity),
                    identity => Self::IdentityRecord(identity),
                }
            }
            kind::IDENTITY_PUSHED => Self::IdentityPushed { status: c.u8()? },
            kind::SLOTS_GET => Self::SlotsGet,
            kind::SLOTS => {
                let link_slot = c.u8()?;
                let mut slots = [SlotInfo::EMPTY; SLOT_COUNT];
                for slot in &mut slots {
                    *slot = SlotInfo {
                        state: c.u8()?,
                        counter: c.u32()?,
                        changed_by: c.u8()?,
                        link_fingerprint: c.array()?,
                        signing_fingerprint: c.array()?,
                    };
                }
                Self::Slots {
                    link_slot,
                    slots: Box::new(slots),
                }
            }
            kind::SLOT_SET => Self::SlotSet {
                slot: c.u8()?,
                keys: Box::new(SlotKeys::new(c.array()?, c.array()?)),
            },
            kind::SLOT_DISABLE => Self::SlotDisable { slot: c.u8()? },
            kind::SLOT_RESULT => Self::SlotResult {
                slot: c.u8()?,
                status: c.u8()?,
                counter: c.u32()?,
            },
            kind::CLUSTER => Self::Cluster {
                version: c.u8()?,
                more: c.u8()? & 0x01 != 0,
                body: ShareBody(std::mem::take(&mut c.bytes).to_vec()),
            },
            kind::SHARE_DIGEST | kind::SHARE_INDEX | kind::SHARE_FETCH | kind::SHARE_CHANGES => {
                let version = c.u8()?;
                let more = c.u8()? & 0x01 != 0;
                Self::Share {
                    kind,
                    version,
                    more,
                    body: ShareBody(std::mem::take(&mut c.bytes).to_vec()),
                }
            }
            kind::DEV_DROP => Self::DevDrop {
                address: c.array()?,
            },
            kind::DEV_DROPPED => Self::DevDropped {
                address: c.array()?,
                status: c.u8()?,
            },
            kind::UNKNOWN_DEVICE => {
                let transport = Transport::from_byte(c.u8()?);
                let address_type = c.u8()?;
                let address = c.array()?;
                let [a, b, d] = c.array::<3>()?;
                let class_of_device = u32::from_le_bytes([a, b, d, 0]);
                let appearance = c.u16()?;
                let seconds = c.u8()?;
                let name_length = usize::from(c.u8()?);
                let name = String::from_utf8_lossy(c.take(name_length)?).into_owned();
                Self::UnknownDevice(UnknownDevice {
                    transport,
                    address_type,
                    address,
                    class_of_device,
                    appearance,
                    seconds,
                    name,
                })
            }
            kind::UNKNOWN_ANSWER => {
                let address = c.array()?;
                let allow = match c.u8()? {
                    0 => false,
                    1 => true,
                    _ => {
                        return Err(MessageError::Malformed {
                            kind,
                            reason: "answer isn't 0 or 1",
                        })
                    }
                };
                Self::UnknownAnswer { address, allow }
            }
            other => Self::Unknown {
                kind: other,
                payload: payload.to_vec(),
            },
        })
    }

    /// A `LINK_QUALITY` rssi as dBm: `None` for [`RSSI_NOT_AVAILABLE`].
    #[must_use]
    pub fn link_quality_dbm(rssi: i8) -> Option<i8> {
        (rssi != RSSI_NOT_AVAILABLE).then_some(rssi)
    }

    /// The payload to send for this message.
    ///
    /// # Errors
    ///
    /// [`MessageError::Invalid`] if the message breaks a protocol limit: a
    /// name over [`MAX_NAME`] bytes, an empty descriptor or report, log text
    /// over [`MAX_LOG_TEXT`] bytes, or a payload over the frame limit.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let kind = self.kind();
        let mut out = Vec::new();
        match self {
            Self::Hello(hello) => {
                out.extend_from_slice(&hello.protocol_version.to_le_bytes());
                out.extend_from_slice(&hello.firmware);
                out.push(hello.max_devices);
                out.extend_from_slice(&hello.max_payload.to_le_bytes());
            }
            Self::Sync => {}
            Self::DevConnected(dev) => {
                let name_length = u8::try_from(dev.name.len())
                    .ok()
                    .filter(|&n| usize::from(n) <= MAX_NAME)
                    .ok_or(invalid(kind, "name over 64 bytes"))?;
                if dev.descriptor.is_empty() {
                    return Err(invalid(kind, "empty report descriptor"));
                }
                let descriptor_length = u16::try_from(dev.descriptor.len())
                    .map_err(|_| invalid(kind, "payload over 2048 bytes"))?;
                out.extend_from_slice(&[dev.dev, dev.transport.to_byte(), dev.address_type]);
                out.extend_from_slice(&dev.address);
                out.push(dev.id_source.to_byte());
                out.extend_from_slice(&dev.vendor_id.to_le_bytes());
                out.extend_from_slice(&dev.product_id.to_le_bytes());
                out.extend_from_slice(&dev.version.to_le_bytes());
                out.push(name_length);
                out.extend_from_slice(dev.name.as_bytes());
                out.extend_from_slice(&descriptor_length.to_le_bytes());
                out.extend_from_slice(&dev.descriptor);
            }
            Self::DevDisconnected { dev, reason } => out.extend_from_slice(&[*dev, *reason]),
            Self::InputReport { dev, report } => {
                if report.is_empty() {
                    return Err(invalid(kind, "empty report"));
                }
                out.push(*dev);
                out.extend_from_slice(report);
            }
            Self::OutputReport {
                dev,
                report_type,
                report,
            } => {
                if report.is_empty() {
                    return Err(invalid(kind, "empty report"));
                }
                out.extend_from_slice(&[*dev, *report_type]);
                out.extend_from_slice(report);
            }
            Self::GetReport {
                dev,
                report_type,
                report_id,
                request,
            } => {
                out.extend_from_slice(&[*dev, *report_type, *report_id]);
                out.extend_from_slice(&request.to_le_bytes());
            }
            Self::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            } => {
                out.push(*dev);
                out.extend_from_slice(&request.to_le_bytes());
                out.extend_from_slice(&[status.to_byte(), *report_type]);
                if *status == ReplyStatus::Ok {
                    out.extend_from_slice(report);
                }
            }
            Self::Ping { cookie } => out.extend_from_slice(&cookie.to_le_bytes()),
            Self::Pong { cookie, ping_time } => {
                out.extend_from_slice(&cookie.to_le_bytes());
                out.extend_from_slice(&ping_time.to_le_bytes());
            }
            Self::Log { level, text } => {
                if text.len() > MAX_LOG_TEXT {
                    return Err(invalid(kind, "log text over 200 bytes"));
                }
                out.push(*level);
                out.extend_from_slice(text.as_bytes());
            }
            Self::Error {
                code,
                frame_type,
                frame_seq,
            } => {
                out.extend_from_slice(&[*code, *frame_type]);
                out.extend_from_slice(&frame_seq.to_le_bytes());
            }
            Self::NetSetup {
                key,
                address,
                port,
                slot,
            } => {
                out.extend_from_slice(key.as_bytes());
                out.extend_from_slice(&address.octets());
                out.extend_from_slice(&port.to_le_bytes());
                if let Some(slot) = slot {
                    out.push(slot.slot);
                    out.extend_from_slice(&*slot.signing_key);
                }
            }
            Self::NetSetupDone { status } => out.push(*status),
            Self::WifiChange {
                id,
                test,
                ssid,
                password,
            } => {
                if ssid.len() > MAX_SSID || password.0.len() > MAX_WIFI_PASSWORD {
                    return Err(invalid(kind, "name or password too long"));
                }
                out.extend_from_slice(&id.to_le_bytes());
                out.push(u8::from(*test));
                out.push(u8::try_from(ssid.len()).unwrap_or(0));
                out.extend_from_slice(ssid);
                out.push(u8::try_from(password.0.len()).unwrap_or(0));
                out.extend_from_slice(&password.0);
            }
            Self::WifiChangeState { id, state, why } => {
                out.extend_from_slice(&id.to_le_bytes());
                out.push(*state);
                out.extend_from_slice(&why.to_le_bytes());
            }
            Self::WifiSetup { ssid, password } => {
                if ssid.len() > MAX_SSID {
                    return Err(invalid(kind, "SSID over 32 bytes"));
                }
                if password.0.len() > MAX_WIFI_PASSWORD {
                    return Err(invalid(kind, "password over 63 bytes"));
                }
                out.push(u8::try_from(ssid.len()).unwrap_or(0));
                out.extend_from_slice(ssid);
                out.push(u8::try_from(password.0.len()).unwrap_or(0));
                out.extend_from_slice(&password.0);
            }
            Self::WifiSetupDone { status } => out.push(*status),
            Self::WifiStatus(status) => {
                let ssid_length = u8::try_from(status.ssid.len())
                    .ok()
                    .filter(|&n| usize::from(n) <= MAX_SSID)
                    .ok_or(invalid(kind, "SSID over 32 bytes"))?;
                out.push(u8::from(status.configured));
                out.extend_from_slice(&status.link_status.to_le_bytes());
                out.extend_from_slice(&status.rssi.to_le_bytes());
                out.extend_from_slice(&status.ipv4.octets());
                out.push(status.net);
                out.push(ssid_length);
                out.extend_from_slice(status.ssid.as_bytes());
                out.push(status.channel);
            }
            Self::WifiScan | Self::SetupNetworkGet => {}
            Self::SetupNetwork { ssid, password } => {
                if ssid.len() > MAX_SSID || password.0.len() > MAX_WIFI_PASSWORD {
                    return Err(invalid(kind, "name or password too long"));
                }
                out.push(u8::try_from(ssid.len()).unwrap_or(0));
                out.extend_from_slice(ssid.as_bytes());
                out.push(u8::try_from(password.0.len()).unwrap_or(0));
                out.extend_from_slice(&password.0);
            }
            Self::WifiScanResult { status, networks } => {
                if networks.len() > MAX_SCAN_NETWORKS {
                    return Err(invalid(kind, "over 24 networks"));
                }
                out.push(*status);
                out.push(u8::try_from(networks.len()).unwrap_or(0));
                for network in networks {
                    let ssid_length = u8::try_from(network.ssid.len())
                        .ok()
                        .filter(|&n| usize::from(n) <= MAX_SSID)
                        .ok_or(invalid(kind, "SSID over 32 bytes"))?;
                    out.extend_from_slice(&network.rssi.to_le_bytes());
                    out.push(u8::from(network.secured));
                    out.push(network.channel);
                    out.push(ssid_length);
                    out.extend_from_slice(network.ssid.as_bytes());
                }
            }
            Self::UpdateBegin {
                size,
                sha256,
                version,
                signature,
                older,
                slot,
            } => {
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(sha256);
                out.extend_from_slice(version);
                if let Some(signature) = signature {
                    out.extend_from_slice(signature);
                    if *older || slot.is_some() {
                        out.push(u8::from(*older));
                        if let Some(slot) = slot {
                            out.push(*slot);
                        }
                    }
                }
            }
            Self::UpdateReady { status, chunk } => {
                out.push(*status);
                out.extend_from_slice(&chunk.to_le_bytes());
            }
            Self::UpdateData { offset, data } => {
                if data.is_empty() {
                    return Err(invalid(kind, "empty data"));
                }
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::UpdateAck { offset, status } => {
                out.extend_from_slice(&offset.to_le_bytes());
                out.push(*status);
            }
            Self::UpdateEnd => {}
            Self::UpdateDone { status } => out.push(*status),
            Self::BluetoothSet { enabled } | Self::BluetoothState { enabled } => {
                out.push(u8::from(*enabled));
            }
            Self::NodeBoard {
                features,
                board,
                serial,
            } => {
                let length = u8::try_from(board.len())
                    .ok()
                    .filter(|&n| usize::from(n) <= MAX_NAME)
                    .ok_or(invalid(kind, "board name over 64 bytes"))?;
                out.extend_from_slice(&[*features, length]);
                out.extend_from_slice(board.as_bytes());
                if let Some(serial) = serial {
                    let length = u8::try_from(serial.len())
                        .ok()
                        .filter(|&n| usize::from(n) <= MAX_NODE_SERIAL)
                        .ok_or(invalid(kind, "serial number over 32 bytes"))?;
                    out.push(length);
                    out.extend_from_slice(serial.as_bytes());
                }
            }
            Self::LinkQuality { dev, rssi } => {
                out.push(*dev);
                out.extend_from_slice(&rssi.to_le_bytes());
            }
            Self::RadioStats(stats) => stats.encode(&mut out)?,
            Self::CaptureStart { seconds } => out.extend_from_slice(&seconds.to_le_bytes()),
            Self::Switch2Wake(call) => call.encode(&mut out),
            Self::Switch2WakeDone { status } => out.push(*status),
            Self::Switch2Heard { call, rssi } => {
                call.encode(&mut out);
                out.extend_from_slice(&rssi.to_le_bytes());
            }
            Self::CaptureStep {
                ago_ms,
                lost,
                kind,
                bytes,
            } => {
                out.extend_from_slice(&ago_ms.to_le_bytes());
                out.extend_from_slice(&[*lost, *kind]);
                out.extend_from_slice(bytes);
            }
            Self::ScanStart { seconds } | Self::RadioWatch { seconds } => out.push(*seconds),
            Self::ScanStop | Self::BondsGet | Self::IdentityGet => {}
            Self::ScanResult(result) => {
                let name_length = u8::try_from(result.name.len())
                    .map_err(|_| invalid(kind, "name over 255 bytes"))?;
                if result.class_of_device > 0x00FF_FFFF {
                    return Err(invalid(kind, "class of device over 24 bits"));
                }
                out.extend_from_slice(&[result.transport.to_byte(), result.address_type]);
                out.extend_from_slice(&result.address);
                out.extend_from_slice(&result.rssi.to_le_bytes());
                out.extend_from_slice(&result.class_of_device.to_le_bytes()[..3]);
                out.extend_from_slice(&result.appearance.to_le_bytes());
                out.push(result.flags);
                out.push(name_length);
                out.extend_from_slice(result.name.as_bytes());
            }
            Self::ScanDone { status } => out.push(*status),
            Self::Pair {
                transport,
                address_type,
                address,
                audio,
            } => {
                out.extend_from_slice(&[transport.to_byte(), *address_type]);
                out.extend_from_slice(address);
                if *audio {
                    out.push(PAIR_AUDIO);
                }
            }
            Self::AudioFormat(format) => format.encode(&mut out),
            Self::AudioPlay {
                dev,
                playing,
                keep_ms,
            } => {
                out.extend_from_slice(&[*dev, u8::from(*playing)]);
                out.extend_from_slice(&keep_ms.to_le_bytes());
            }
            Self::AudioData {
                dev,
                number,
                frames,
                data,
            } => {
                check_audio_frames(*frames, data)?;
                out.push(*dev);
                out.extend_from_slice(&number.to_le_bytes());
                out.push(*frames);
                out.extend_from_slice(data);
            }
            Self::AudioVolume { dev, volume } => out.extend_from_slice(&[*dev, *volume]),
            Self::AudioStatus(status) => status.encode(&mut out),
            Self::AudioWatch(list) => {
                if list.len() > MAX_WATCHED {
                    return Err(invalid(kind, "more than 8 headphones"));
                }
                out.push(u8::try_from(list.len()).unwrap_or(u8::MAX));
                for one in list {
                    out.extend_from_slice(&one.address);
                    out.push(u8::try_from(one.name.len()).unwrap_or(u8::MAX));
                    out.extend_from_slice(&one.name);
                }
            }
            Self::AudioHeard {
                address,
                rssi,
                taken,
            } => {
                out.extend_from_slice(address);
                out.extend_from_slice(&rssi.to_le_bytes());
                out.push(u8::from(*taken));
            }
            Self::AudioMic { dev, state } => {
                let [state, reason] = state.to_bytes();
                out.extend_from_slice(&[*dev, state, reason]);
            }
            Self::AudioVoice {
                dev,
                number,
                damaged,
                data,
            } => {
                out.push(*dev);
                out.extend_from_slice(&number.to_le_bytes());
                out.push(u8::from(*damaged));
                out.extend_from_slice(data);
            }
            Self::PadSet(PadSet::Pair(seconds)) => {
                out.push(1);
                out.extend_from_slice(&seconds.to_le_bytes());
            }
            Self::PadSet(PadSet::StopPairing) => out.push(2),
            Self::PadSet(PadSet::Forget) => out.push(3),
            Self::PadSet(PadSet::Call) => out.push(4),
            Self::PadSet(PadSet::Leave) => out.push(5),
            Self::PadIdentity(PadIdentity::Converted) => out.push(0),
            Self::PadIdentity(PadIdentity::AsIs(device)) => {
                out.push(1);
                device.encode(kind, &mut out)?;
            }
            Self::PadStatus(link) => out.push(*link as u8),
            Self::PadReport {
                report_type,
                report,
            } => {
                if report.len() > MAX_PAD_REPORT {
                    return Err(invalid(kind, "the report is too long"));
                }
                out.push(*report_type);
                out.extend_from_slice(report);
            }
            Self::PadAsk { report_type, id } => out.extend_from_slice(&[*report_type, *id]),
            Self::TvSet(TvSet::Pair { seconds, name }) => {
                if name.is_empty() || name.len() > MAX_TV_NAME {
                    return Err(invalid(kind, "name not 1 to 20 bytes"));
                }
                out.push(1);
                out.extend_from_slice(&seconds.to_le_bytes());
                out.extend_from_slice(name.as_bytes());
            }
            Self::TvSet(TvSet::StopPairing) => out.push(2),
            Self::TvSet(TvSet::Forget) => out.push(3),
            Self::TvInput { report, data } => {
                if tv_report::length(*report) != Some(data.len()) {
                    return Err(invalid(kind, "not a report"));
                }
                out.push(*report);
                out.extend_from_slice(data);
            }
            Self::TvStatus { state, leds } => out.extend_from_slice(&[*state as u8, *leds]),
            Self::PairProgress {
                address,
                step: value,
            }
            | Self::PairResult {
                address,
                status: value,
            }
            | Self::BondDeleted {
                address,
                status: value,
            }
            | Self::BondPushed {
                address,
                status: value,
            }
            | Self::DevDropped {
                address,
                status: value,
            } => {
                out.extend_from_slice(address);
                out.push(*value);
            }
            Self::PairPrompt {
                address,
                kind: prompt,
                passkey,
            }
            | Self::PairInput {
                address,
                kind: prompt,
                passkey,
            } => {
                out.extend_from_slice(address);
                out.push(*prompt);
                out.extend_from_slice(&passkey.to_le_bytes());
            }
            Self::BondDelete { address }
            | Self::DevDrop { address }
            | Self::AudioCall { address } => {
                out.extend_from_slice(address);
            }
            Self::BondRecord(record) | Self::BondPush(record) => {
                out.extend_from_slice(record.as_bytes());
            }
            Self::BondsEnd { count } => out.push(*count),
            Self::NodeSettings(settings) => {
                for setting in settings {
                    let length = u8::try_from(setting.value.len())
                        .map_err(|_| invalid(kind, "setting value over 255 bytes"))?;
                    out.push(setting.key);
                    out.push(length);
                    out.extend_from_slice(&setting.value);
                }
            }
            Self::ConsoleInput(input) => input.encode(&mut out),
            Self::ConsoleInputAck {
                number,
                shown,
                shown_at,
            } => {
                for value in [number, shown, shown_at] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            }
            Self::ConsoleOutput(slots) => {
                out.push(u8::try_from(CONSOLE_OUTPUT_SLOT_MOTORS).unwrap_or(u8::MAX));
                for slot in slots {
                    out.extend_from_slice(&slot.rumble);
                    out.push(slot.lights);
                    out.extend_from_slice(&slot.motors);
                }
            }
            Self::ConsoleStatus {
                attached,
                asleep,
                asked,
            } => out.extend_from_slice(&[u8::from(*attached) | u8::from(*asleep) << 1, *asked]),
            Self::Arbitration { mode } => out.push(*mode),
            Self::InputOffer { port } => out.extend_from_slice(&port.to_le_bytes()),
            Self::HandoffOverrides(entries) => {
                if entries.len() > MAX_HANDOFF_OVERRIDES {
                    return Err(invalid(kind, "more than 32 devices"));
                }
                out.push(u8::try_from(entries.len()).unwrap_or(u8::MAX));
                for entry in entries {
                    out.extend_from_slice(&entry.address);
                    out.push(entry.choice);
                }
            }
            Self::AdvSeen {
                address_type,
                address,
                rssi,
                kind: advert,
                flags,
            } => {
                out.push(*address_type);
                out.extend_from_slice(address);
                out.extend_from_slice(&rssi.to_le_bytes());
                out.extend_from_slice(&[*advert, *flags]);
            }
            Self::Connect {
                address_type,
                address,
            } => {
                out.push(*address_type);
                out.extend_from_slice(address);
            }
            Self::ConnectFailed {
                address_type,
                address,
                status,
            } => {
                out.push(*address_type);
                out.extend_from_slice(address);
                out.push(*status);
            }
            Self::LinkWeak {
                transport,
                address,
                rssi,
                seconds,
            }
            | Self::Handoff {
                transport,
                address,
                rssi,
                seconds,
            } => {
                out.push(transport.to_byte());
                out.extend_from_slice(address);
                out.extend_from_slice(&rssi.to_le_bytes());
                out.push(*seconds);
            }
            Self::Identity(identity) => {
                out.extend_from_slice(&identity.active);
                out.extend_from_slice(&identity.factory);
                out.extend_from_slice(&[identity.flags, identity.bonds]);
            }
            Self::IdentityRecord(identity) => {
                if let Some(identity) = identity {
                    out.extend_from_slice(identity.as_bytes());
                }
            }
            Self::IdentityPush(identity) => out.extend_from_slice(identity.as_bytes()),
            Self::IdentityPushed { status } => out.push(*status),
            Self::SlotsGet => {}
            Self::Slots { link_slot, slots } => {
                out.push(*link_slot);
                for slot in slots {
                    out.push(slot.state);
                    out.extend_from_slice(&slot.counter.to_le_bytes());
                    out.push(slot.changed_by);
                    out.extend_from_slice(&slot.link_fingerprint);
                    out.extend_from_slice(&slot.signing_fingerprint);
                }
            }
            Self::SlotSet { slot, keys } => {
                out.push(*slot);
                out.extend_from_slice(keys.as_bytes());
            }
            Self::SlotDisable { slot } => out.push(*slot),
            Self::SlotResult {
                slot,
                status,
                counter,
            } => {
                out.extend_from_slice(&[*slot, *status]);
                out.extend_from_slice(&counter.to_le_bytes());
            }
            Self::Cluster {
                version,
                more,
                body,
            } => {
                out.extend_from_slice(&[*version, u8::from(*more)]);
                out.extend_from_slice(&body.0);
            }
            Self::Share {
                version,
                more,
                body,
                ..
            } => {
                out.extend_from_slice(&[*version, u8::from(*more)]);
                out.extend_from_slice(&body.0);
            }
            Self::UnknownDevice(device) => {
                let name_length = u8::try_from(device.name.len())
                    .map_err(|_| invalid(kind, "name over 255 bytes"))?;
                if device.class_of_device > 0x00FF_FFFF {
                    return Err(invalid(kind, "class of device over 24 bits"));
                }
                out.extend_from_slice(&[device.transport.to_byte(), device.address_type]);
                out.extend_from_slice(&device.address);
                out.extend_from_slice(&device.class_of_device.to_le_bytes()[..3]);
                out.extend_from_slice(&device.appearance.to_le_bytes());
                out.push(device.seconds);
                out.push(name_length);
                out.extend_from_slice(device.name.as_bytes());
            }
            Self::UnknownAnswer { address, allow } => {
                out.extend_from_slice(address);
                out.push(u8::from(*allow));
            }
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        if out.len() > MAX_PAYLOAD {
            return Err(invalid(kind, "payload over 2048 bytes"));
        }
        Ok(out)
    }
}

// =============================================================================
// Tests (the shared vectors are in tests/tunnel_vectors.rs)
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests;
