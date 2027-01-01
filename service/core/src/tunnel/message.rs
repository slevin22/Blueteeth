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
/// Largest value in one `NODE_SETTINGS` entry (its length is a u8).
pub const MAX_SETTING_VALUE: usize = 255;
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
    /// Its value, at most [`MAX_SETTING_VALUE`] bytes.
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

fn invalid(kind: u8, reason: &'static str) -> MessageError {
    MessageError::Invalid { kind, reason }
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
            } => {
                out.extend_from_slice(&[transport.to_byte(), *address_type]);
                out.extend_from_slice(address);
            }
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
            Self::BondDelete { address } | Self::DevDrop { address } => {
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
mod tests {
    use super::*;

    #[test]
    fn a_switch_2_call_is_as_the_nodes_have_it() {
        let call = Switch2Call {
            controller: [1, 2, 3, 4, 5, 6],
            product: 0x2066,
            console: [0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97],
        };
        let bytes = [
            1, 2, 3, 4, 5, 6, 0x66, 0x20, 0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97,
        ];
        assert_eq!(Message::Switch2Wake(call).encode().unwrap(), bytes);
        let mut heard = bytes.to_vec();
        heard.push(0xC4);
        let message = Message::Switch2Heard { call, rssi: -60 };
        assert_eq!(message.encode().unwrap(), heard);
        assert_eq!(
            Message::decode(kind::SWITCH2_HEARD, &heard).unwrap(),
            message
        );
        assert!(Message::decode(kind::SWITCH2_WAKE, &bytes[..13]).is_err());
    }

    #[test]
    fn a_consoles_mouse_follows_the_triggers() {
        let pad = PadState {
            buttons: 0x10,
            left_x: 0x800,
            left_y: 0x800,
            right_x: 0x800,
            right_y: 0x800,
            motion: None,
            triggers: Some([1, 2]),
            mouse: Some(MouseTotal {
                x: 0x0102,
                y: 0xFFFE,
                wheel: 7,
            }),
        };
        let input = Message::ConsoleInput(Box::new(ConsoleInput {
            number: 1,
            slots: [Some(pad), None, None, None],
            changes: Vec::new(),
        }));
        let bytes = input.encode().unwrap();
        assert_eq!((bytes.len(), bytes[5]), (5 + 1 + 30, 30));
        assert_eq!(bytes[29..], [1, 2, 2, 1, 0xFE, 0xFF, 7]);
        let Message::ConsoleInput(read) = Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap()
        else {
            panic!("another message");
        };
        assert_eq!(read.slots[0].unwrap().mouse, pad.mouse);
    }

    #[test]
    fn console_messages_survive_the_wire() {
        let pad = PadState {
            buttons: 0x80_0008,
            left_x: 0x200,
            left_y: 0xE00,
            right_x: 0x800,
            right_y: 0x801,
            motion: None,
            triggers: None,
            mouse: None,
        };
        let input = Message::ConsoleInput(Box::new(ConsoleInput {
            number: 0x0102,
            slots: [None, Some(pad), None, None],
            changes: vec![ConsoleChange {
                behind: 3,
                slot: 1,
                buttons: 8,
            }],
        }));
        let bytes = input.encode().unwrap();
        // As firmware/src/console_slots.c reads it.
        let expected = [
            2, 1, 0, 0, 2, 11, 8, 0, 0x80, 0, 2, 0, 0x0E, 0, 8, 1, 8, 3, 0, 1, 8, 0, 0,
        ];
        assert_eq!(bytes, expected);
        assert_eq!(Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap(), input);
        for cut in (0..bytes.len()).filter(|cut| *cut != 17) {
            assert!(Message::decode(kind::CONSOLE_INPUT, &bytes[..cut]).is_err());
        }
        // With how it moves.
        let moving = Message::ConsoleInput(Box::new(ConsoleInput {
            number: 1,
            slots: [
                Some(PadState {
                    motion: Some(PadMotion {
                        accel: [1, -2, 3],
                        gyro: [4, 5, i16::MIN],
                    }),
                    ..pad
                }),
                None,
                None,
                None,
            ],
            changes: Vec::new(),
        }));
        let bytes = moving.encode().unwrap();
        assert_eq!(bytes[5], 23);
        assert_eq!(bytes[17..], [1, 0, 0xFE, 0xFF, 3, 0, 4, 0, 5, 0, 0, 0x80]);
        assert_eq!(
            Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap(),
            moving
        );
        let ack = [1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
        assert_eq!(
            Message::decode(kind::CONSOLE_INPUT_ACK, &ack).unwrap(),
            Message::ConsoleInputAck {
                number: 1,
                shown: 2,
                shown_at: 3
            }
        );
        assert_eq!(
            Message::decode(kind::CONSOLE_STATUS, &[1, 0x0F]).unwrap(),
            Message::ConsoleStatus {
                attached: true,
                asleep: false,
                asked: 0x0F
            }
        );
        let mut slots = [ConsoleWants::default(); CONSOLE_SLOTS];
        slots[1] = ConsoleWants {
            rumble: [1, 2, 3, 4, 5, 6, 7, 8],
            lights: 0x10,
            motors: [200, 7],
        };
        let wants = Message::ConsoleOutput(slots);
        let bytes = wants.encode().unwrap();
        assert_eq!(bytes.len(), 45);
        assert_eq!(bytes[12..23], [1, 2, 3, 4, 5, 6, 7, 8, 0x10, 200, 7]);
        assert_eq!(
            Message::decode(kind::CONSOLE_OUTPUT, &bytes).unwrap(),
            wants
        );
        assert!(Message::decode(kind::CONSOLE_OUTPUT, &bytes[..36]).is_err());
    }

    #[test]
    fn network_messages_round_trip_and_hide_secrets() {
        let setup = Message::NetSetup {
            key: NodeKey::from_bytes([0x11; 32]),
            address: Ipv4Addr::new(192, 168, 1, 20),
            port: 47_130,
            slot: None,
        };
        let payload = setup.encode().unwrap();
        assert_eq!(payload.len(), 38);
        assert_eq!(&payload[32..], &[192, 168, 1, 20, 0x1A, 0xB8]);
        assert_eq!(Message::decode(kind::NET_SETUP, &payload).unwrap(), setup);
        assert!(!format!("{setup:?}").contains("17"), "no key in Debug");

        // With a slot (firmware 0.12.0): 104 bytes, the slot then its key.
        let with_slot = Message::NetSetup {
            key: NodeKey::from_bytes([0x11; 32]),
            address: Ipv4Addr::new(192, 168, 1, 20),
            port: 47_130,
            slot: Some(NetSetupSlot {
                slot: 3,
                signing_key: Box::new([0x77; 65]),
            }),
        };
        let payload = with_slot.encode().unwrap();
        assert_eq!(payload.len(), 104);
        assert_eq!(&payload[..38], &setup.encode().unwrap()[..]);
        assert_eq!(payload[38], 3);
        assert_eq!(&payload[39..], &[0x77; 65][..]);
        assert_eq!(
            Message::decode(kind::NET_SETUP, &payload).unwrap(),
            with_slot
        );
        assert!(Message::decode(kind::NET_SETUP, &payload[..80]).is_err());
        let shown = format!("{with_slot:?}");
        assert!(!shown.contains("17") && !shown.contains("119"), "{shown}");

        // The phone set-up network's password isn't shown by Debug, and one
        // no WPA2 network could have isn't taken.
        let network = [&[2][..], b"BT", &[14], b"abcd-efgh-jkmn"].concat();
        let told = Message::decode(kind::SETUP_NETWORK, &network).unwrap();
        assert_eq!(told.encode().unwrap(), network);
        assert!(!format!("{told:?}").contains("efgh"));
        assert!(Message::decode(kind::SETUP_NETWORK, &network[..9]).is_err());
        assert_eq!(WifiPassword::new(b"abcd\nefgh".to_vec()).text(), None);
        assert_eq!(WifiPassword::new(Vec::new()).text(), None);

        let status = Message::WifiStatus(WifiStatus {
            configured: true,
            link_status: -3,
            rssi: -70,
            ipv4: Ipv4Addr::UNSPECIFIED,
            net: 1,
            ssid: "Home".into(),
            channel: 11,
        });
        let payload = status.encode().unwrap();
        assert_eq!(
            payload,
            [1, 0xFD, 0xBA, 0, 0, 0, 0, 1, 4, b'H', b'o', b'm', b'e', 11]
        );
        assert_eq!(
            Message::decode(kind::WIFI_STATUS, &payload).unwrap(),
            status
        );
        // Firmware before 0.14.1 ends at the name.
        assert!(matches!(
            Message::decode(kind::WIFI_STATUS, &payload[..13]).unwrap(),
            Message::WifiStatus(WifiStatus { channel: 0, .. })
        ));
        assert!(Message::decode(kind::WIFI_STATUS, &payload[..8]).is_err());

        let join = Message::WifiSetup {
            ssid: b"Home".to_vec(),
            password: WifiPassword::new(b"password1".to_vec()),
        };
        let payload = join.encode().unwrap();
        assert_eq!(Message::decode(kind::WIFI_SETUP, &payload).unwrap(), join);
        assert!(!format!("{join:?}").contains("password1"));
        let too_long = Message::WifiSetup {
            ssid: vec![b'x'; 33],
            password: WifiPassword::new(Vec::new()),
        };
        assert!(too_long.encode().is_err());
        assert_eq!(
            Message::decode(kind::NET_SETUP_DONE, &[0]).unwrap(),
            Message::NetSetupDone { status: 0 }
        );
        assert_eq!(
            Message::decode(kind::WIFI_SETUP_DONE, &[1]).unwrap(),
            Message::WifiSetupDone { status: 1 }
        );
    }

    #[test]
    fn update_messages_match_the_node() {
        let begin = Message::UpdateBegin {
            size: 0x0008_7600,
            sha256: [0xAB; 32],
            version: [0, 9, 1],
            signature: None,
            older: false,
            slot: None,
        };
        let payload = begin.encode().unwrap();
        assert_eq!(payload.len(), 39);
        assert_eq!(&payload[..4], &[0x00, 0x76, 0x08, 0x00]);
        assert_eq!(&payload[36..], &[0, 9, 1]);
        assert_eq!(
            Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
            begin
        );
        // Signed (firmware 0.11.13): the signature follows, 103 bytes.
        let signed = Message::UpdateBegin {
            size: 0x0008_7600,
            sha256: [0xAB; 32],
            version: [0, 11, 13],
            signature: Some([0x5A; 64]),
            older: false,
            slot: None,
        };
        let payload = signed.encode().unwrap();
        assert_eq!(payload.len(), 103);
        assert_eq!(&payload[36..39], &[0, 11, 13]);
        assert_eq!(&payload[39..], &[0x5A; 64]);
        assert_eq!(
            Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
            signed
        );
        assert!(
            Message::decode(kind::UPDATE_BEGIN, &payload[..70]).is_err(),
            "a cut signature"
        );
        // Going back (firmware 0.11.25): a flags byte follows, 104 bytes.
        let back = Message::UpdateBegin {
            size: 0x0008_7600,
            sha256: [0xAB; 32],
            version: [0, 11, 24],
            signature: Some([0x5A; 64]),
            older: true,
            slot: None,
        };
        let payload = back.encode().unwrap();
        assert_eq!(payload.len(), 104);
        assert_eq!(payload[103], 0x01);
        assert_eq!(Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(), back);
        // Signed by a slot (firmware 0.12.0): flags then the slot, 105 bytes.
        for older in [false, true] {
            let slotted = Message::UpdateBegin {
                size: 0x0008_7600,
                sha256: [0xAB; 32],
                version: [0, 12, 0],
                signature: Some([0x5A; 64]),
                older,
                slot: Some(5),
            };
            let payload = slotted.encode().unwrap();
            assert_eq!(payload.len(), 105);
            assert_eq!(payload[103], u8::from(older));
            assert_eq!(payload[104], 5);
            assert_eq!(
                Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
                slotted
            );
        }
        assert_eq!(
            Message::decode(kind::UPDATE_READY, &[3, 0x00, 0x04]).unwrap(),
            Message::UpdateReady {
                status: 3,
                chunk: 1024
            }
        );
        let data = Message::UpdateData {
            offset: 2048,
            data: vec![1, 2, 3],
        };
        assert_eq!(data.encode().unwrap(), [0, 8, 0, 0, 1, 2, 3]);
        assert!(Message::UpdateData {
            offset: 0,
            data: Vec::new()
        }
        .encode()
        .is_err());
        assert_eq!(
            Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0, 1]).unwrap(),
            Message::UpdateAck {
                offset: 1024,
                status: 1
            }
        );
        assert!(Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0]).is_err());
        assert!(Message::UpdateEnd.encode().unwrap().is_empty());
        assert_eq!(Message::UpdateEnd.kind(), 0x7B);
        assert_eq!(
            Message::decode(kind::UPDATE_DONE, &[0]).unwrap(),
            Message::UpdateDone { status: 0 }
        );
    }

    #[test]
    fn bluetooth_messages_match_the_node() {
        let set = Message::BluetoothSet { enabled: false };
        assert_eq!(set.kind(), 0x7D);
        assert_eq!(set.encode().unwrap(), [0]);
        assert_eq!(
            Message::BluetoothSet { enabled: true }.encode().unwrap(),
            [1]
        );
        assert_eq!(Message::decode(kind::BLUETOOTH_SET, &[0]).unwrap(), set);
        let state = Message::BluetoothState { enabled: true };
        assert_eq!(state.kind(), 0x7E);
        assert_eq!(state.encode().unwrap(), [1]);
        assert_eq!(Message::decode(kind::BLUETOOTH_STATE, &[1]).unwrap(), state);
        assert_eq!(
            Message::decode(kind::BLUETOOTH_STATE, &[0]).unwrap(),
            Message::BluetoothState { enabled: false }
        );
        assert!(Message::decode(kind::BLUETOOTH_STATE, &[]).is_err());
    }

    #[test]
    fn node_board_matches_the_node() {
        // As firmware/tests/test_tunnel.c encodes it.
        let mut payload = vec![0x01, 7];
        payload.extend_from_slice(b"pico2_w");
        let board = Message::NodeBoard {
            features: NODE_BOARD_UPDATES,
            board: "pico2_w".into(),
            serial: None,
        };
        assert_eq!(board.kind(), 0x25);
        assert_eq!(Message::decode(kind::NODE_BOARD, &payload).unwrap(), board);
        assert_eq!(board.encode().unwrap(), payload);
        assert!(Message::decode(kind::NODE_BOARD, &[0, 6, b'p']).is_err());
        assert!(Message::decode(kind::NODE_BOARD, &[0, 65]).is_err());
        // The serial number (firmware 0.11.26), as test_tunnel.c encodes it.
        let mut payload = vec![0, 12];
        payload.extend_from_slice(b"esp32_atom_u");
        payload.push(16);
        payload.extend_from_slice(b"E53264B708000190");
        let board = Message::NodeBoard {
            features: 0,
            board: "esp32_atom_u".into(),
            serial: Some("E53264B708000190".into()),
        };
        assert_eq!(Message::decode(kind::NODE_BOARD, &payload).unwrap(), board);
        assert_eq!(board.encode().unwrap(), payload);
        // Cut short, too long, or not a plain name: refused.
        assert!(Message::decode(kind::NODE_BOARD, &payload[..payload.len() - 1]).is_err());
        let mut long = payload[..14].to_vec();
        long.push(33);
        long.extend_from_slice(&[b'A'; 33]);
        assert!(Message::decode(kind::NODE_BOARD, &long).is_err());
        let mut odd = payload[..14].to_vec();
        odd.extend_from_slice(&[3, b'.', b'.', b'/']);
        assert!(Message::decode(kind::NODE_BOARD, &odd).is_err());
    }

    #[test]
    fn radio_stats_match_the_node() {
        // The bytes firmware/tests/test_pc_hearing.c expects of the node.
        #[rustfmt::skip]
        let bytes = [
            1, 0xE8, 3, 0x60, 0, 0x30, 0, 3, 0, 2, 0, 0xF4, 1, 3, 0, 1, 0, 1,
            2, 1, 6, 0, 2, 0, 1, 0, 50, 0, 0x2C, 1, 0xFF, 0x01, 0xFE, 0xFF, 0x1F, 0, 0, 0, 0, 0,
        ];
        let message = Message::decode(kind::RADIO_STATS, &bytes).unwrap();
        assert_eq!(message.encode().unwrap(), bytes);
        let Message::RadioStats(stats) = message else {
            panic!("not radio stats")
        };
        assert!(stats.listening);
        assert_eq!(
            (stats.period_ms, stats.adverts, stats.senders),
            (1000, 3, 2)
        );
        assert_eq!((stats.scan_interval, stats.scan_window), (96, 48));
        let link = &stats.links[0];
        assert_eq!((link.dev, link.interval), (2, 6));
        assert_eq!((link.packets_in, link.bytes_out), (2, 300));
        assert_eq!(link.avoided(), Some((9..17).collect()));
        // A device it says more of than the message holds.
        assert!(Message::decode(kind::RADIO_STATS, &bytes[..39]).is_err());
    }

    #[test]
    fn link_quality_matches_the_node() {
        // dev 2, -67 dBm (0xBD).
        let reading = Message::decode(kind::LINK_QUALITY, &[2, 0xBD]).unwrap();
        assert_eq!(reading, Message::LinkQuality { dev: 2, rssi: -67 });
        assert_eq!(reading.kind(), 0x24);
        assert_eq!(reading.encode().unwrap(), [2, 0xBD]);
        assert_eq!(Message::link_quality_dbm(-67), Some(-67));
        // 127: no reading.
        let none = Message::decode(kind::LINK_QUALITY, &[0, 0x7F]).unwrap();
        assert_eq!(none, Message::LinkQuality { dev: 0, rssi: 127 });
        assert_eq!(Message::link_quality_dbm(127), None);
        assert_eq!(Message::link_quality_dbm(-128), Some(-128));
        // Longer is fine (later fields), shorter isn't.
        assert_eq!(
            Message::decode(kind::LINK_QUALITY, &[1, 0xC4, 9]).unwrap(),
            Message::LinkQuality { dev: 1, rssi: -60 }
        );
        assert!(Message::decode(kind::LINK_QUALITY, &[1]).is_err());
    }

    #[test]
    fn wifi_scan_messages_round_trip() {
        let change = Message::WifiChange {
            id: 0x0403_0201,
            test: true,
            ssid: b"New".to_vec(),
            password: WifiPassword::new(b"abcdefgh".to_vec()),
        };
        let payload = change.encode().unwrap();
        assert_eq!(payload, b"\x01\x02\x03\x04\x01\x03New\x08abcdefgh");
        assert_eq!(Message::decode(0x2A, &payload).unwrap(), change);
        assert!(!format!("{change:?}").contains("abcdefgh"));
        assert_eq!(
            Message::decode(0x2B, &[1, 2, 3, 4, 3, 0xFD]).unwrap(),
            Message::WifiChangeState {
                id: 0x0403_0201,
                state: 3,
                why: -3
            }
        );
        assert_eq!(Message::WifiScan.kind(), 0x75);
        assert!(Message::WifiScan.encode().unwrap().is_empty());
        assert_eq!(
            Message::decode(kind::WIFI_SCAN, &[]).unwrap(),
            Message::WifiScan
        );

        let result = Message::WifiScanResult {
            status: 0,
            networks: vec![
                WifiNetwork {
                    ssid: "Home".into(),
                    rssi: -48,
                    secured: true,
                    channel: 6,
                },
                WifiNetwork {
                    ssid: "Cafe".into(),
                    rssi: -71,
                    secured: false,
                    channel: 11,
                },
            ],
        };
        let payload = result.encode().unwrap();
        assert_eq!(
            payload,
            [0, 2, 0xD0, 1, 6, 4, b'H', b'o', b'm', b'e', 0xB9, 0, 11, 4, b'C', b'a', b'f', b'e']
        );
        assert_eq!(result.kind(), 0x76);
        assert_eq!(
            Message::decode(kind::WIFI_SCAN_RESULT, &payload).unwrap(),
            result
        );
        assert!(Message::decode(kind::WIFI_SCAN_RESULT, &payload[..12]).is_err());
        assert_eq!(
            Message::decode(kind::WIFI_SCAN_RESULT, &[1, 0]).unwrap(),
            Message::WifiScanResult {
                status: 1,
                networks: Vec::new()
            }
        );

        let too_many = Message::WifiScanResult {
            status: 0,
            networks: vec![
                WifiNetwork {
                    ssid: "x".into(),
                    rssi: -50,
                    secured: false,
                    channel: 1,
                };
                25
            ],
        };
        assert!(too_many.encode().is_err());
    }

    const ADDRESS: [u8; 6] = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];

    #[test]
    fn scan_messages_match_the_layout() {
        let start = Message::ScanStart { seconds: 20 };
        assert_eq!(start.kind(), 0x30);
        assert_eq!(start.encode().unwrap(), [20]);
        assert_eq!(Message::decode(kind::SCAN_START, &[20]).unwrap(), start);
        assert_eq!(Message::ScanStop.kind(), 0x31);
        assert!(Message::ScanStop.encode().unwrap().is_empty());

        // Classic, public, -60 dBm, class 0x002508 (gamepad), no appearance,
        // flags 0b10 (pairing mode), name "Pro".
        let payload = [
            1, 0, 0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C, 0xC4, 0x08, 0x25, 0x00, 0x00, 0x00, 0x02, 3,
            b'P', b'r', b'o',
        ];
        let result = Message::decode(kind::SCAN_RESULT, &payload).unwrap();
        assert_eq!(
            result,
            Message::ScanResult(ScanResult {
                transport: Transport::Classic,
                address_type: 0,
                address: ADDRESS,
                rssi: -60,
                class_of_device: 0x00_2508,
                appearance: 0,
                flags: 2,
                name: "Pro".into(),
            })
        );
        assert_eq!(result.kind(), 0x32);
        assert_eq!(result.encode().unwrap(), payload);
        // LE with an appearance (0x03C4 gamepad), no name yet.
        let le = [2, 1, 1, 2, 3, 4, 5, 6, 0xB0, 0, 0, 0, 0xC4, 0x03, 0x03, 0];
        let Message::ScanResult(le) = Message::decode(kind::SCAN_RESULT, &le).unwrap() else {
            panic!("not a scan result");
        };
        assert_eq!(
            (
                le.transport,
                le.address_type,
                le.rssi,
                le.appearance,
                le.flags
            ),
            (Transport::Le, 1, -80, 0x03C4, 3)
        );
        assert!(le.name.is_empty());
        assert!(
            Message::decode(kind::SCAN_RESULT, &payload[..18]).is_err(),
            "name cut short"
        );
        assert!(Message::decode(kind::SCAN_RESULT, &payload[..14]).is_err());

        assert_eq!(
            Message::decode(kind::SCAN_DONE, &[3]).unwrap(),
            Message::ScanDone { status: 3 }
        );
        assert!(Message::decode(kind::SCAN_DONE, &[]).is_err());
    }

    #[test]
    fn pairing_messages_match_the_layout() {
        let pair = Message::Pair {
            transport: Transport::Le,
            address_type: 1,
            address: ADDRESS,
        };
        assert_eq!(pair.kind(), 0x34);
        let payload = pair.encode().unwrap();
        assert_eq!(payload, [2, 1, 0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C]);
        assert_eq!(Message::decode(kind::PAIR, &payload).unwrap(), pair);

        let mut progress = ADDRESS.to_vec();
        progress.push(3);
        assert_eq!(
            Message::decode(kind::PAIR_PROGRESS, &progress).unwrap(),
            Message::PairProgress {
                address: ADDRESS,
                step: 3
            }
        );
        // Kind 2 (confirm), passkey 123456 = 0x0001E240.
        let mut prompt = ADDRESS.to_vec();
        prompt.extend_from_slice(&[2, 0x40, 0xE2, 0x01, 0x00]);
        let decoded = Message::decode(kind::PAIR_PROMPT, &prompt).unwrap();
        assert_eq!(
            decoded,
            Message::PairPrompt {
                address: ADDRESS,
                kind: 2,
                passkey: 123_456
            }
        );
        assert_eq!(decoded.encode().unwrap(), prompt);
        assert!(Message::decode(kind::PAIR_PROMPT, &prompt[..10]).is_err());

        let input = Message::PairInput {
            address: ADDRESS,
            kind: 3,
            passkey: 999_999,
        };
        assert_eq!(input.kind(), 0x37);
        let mut expected = ADDRESS.to_vec();
        expected.extend_from_slice(&[3, 0x3F, 0x42, 0x0F, 0x00]);
        assert_eq!(input.encode().unwrap(), expected);

        let mut result = ADDRESS.to_vec();
        result.push(0);
        assert_eq!(
            Message::decode(kind::PAIR_RESULT, &result).unwrap(),
            Message::PairResult {
                address: ADDRESS,
                status: 0
            }
        );
        assert!(Message::decode(kind::PAIR_RESULT, &ADDRESS).is_err());
    }

    #[test]
    fn bond_messages_match_the_layout_and_hide_keys() {
        let delete = Message::BondDelete { address: ADDRESS };
        assert_eq!(delete.kind(), 0x39);
        assert_eq!(delete.encode().unwrap(), ADDRESS);
        let mut deleted = ADDRESS.to_vec();
        deleted.push(1);
        assert_eq!(
            Message::decode(kind::BOND_DELETED, &deleted).unwrap(),
            Message::BondDeleted {
                address: ADDRESS,
                status: 1
            }
        );
        assert_eq!(Message::BondsGet.kind(), 0x3B);
        assert!(Message::BondsGet.encode().unwrap().is_empty());
        assert_eq!(
            Message::decode(kind::BONDS_END, &[4]).unwrap(),
            Message::BondsEnd { count: 4 }
        );
        let mut pushed = ADDRESS.to_vec();
        pushed.push(2);
        assert_eq!(
            Message::decode(kind::BOND_PUSHED, &pushed).unwrap(),
            Message::BondPushed {
                address: ADDRESS,
                status: 2
            }
        );

        // A Classic record: prefix, then key type and a 16-byte link key.
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&ADDRESS);
        bytes.push(4);
        bytes.extend_from_slice(&[0x5A; 16]);
        let Message::BondRecord(record) = Message::decode(kind::BOND_RECORD, &bytes).unwrap()
        else {
            panic!("not a bond record");
        };
        assert_eq!(record.transport(), Transport::Classic);
        assert_eq!(record.address_type(), 0);
        assert_eq!(record.address(), ADDRESS);
        assert_eq!(record.as_bytes(), bytes.as_slice());
        let debug = format!("{:?}", Message::BondRecord(record.clone()));
        assert!(debug.contains("98:B6:E9:01:02:7C"), "{debug}");
        assert!(
            !debug.contains("90") && !debug.contains("5A"),
            "no key in Debug: {debug}"
        );
        let push = Message::BondPush(record);
        assert_eq!(push.kind(), 0x3E);
        assert_eq!(push.encode().unwrap(), bytes);
        assert_eq!(Message::decode(kind::BOND_PUSH, &bytes).unwrap(), push);

        // Just the prefix, or nothing, is too short; over 256 bytes isn't kept.
        assert!(matches!(
            Message::decode(kind::BOND_RECORD, &bytes[..8]),
            Err(MessageError::TooShort { .. })
        ));
        assert!(matches!(
            Message::decode(kind::BOND_RECORD, &[0; 257]),
            Err(MessageError::Malformed { .. })
        ));
        assert!(Message::decode(kind::BOND_RECORD, &[0; 256]).is_ok());
        assert!(BondRecord::new(vec![1; 8]).is_none());
    }

    #[test]
    fn room_messages_match_the_layout() {
        let messages = [
            (Message::Arbitration { mode: 1 }, vec![1]),
            (
                Message::AdvSeen {
                    address_type: 1,
                    address: ADDRESS,
                    rssi: -58,
                    kind: 2,
                    flags: 1,
                },
                [&[1][..], &ADDRESS, &[0xC6, 2, 1]].concat(),
            ),
            (
                Message::Connect {
                    address_type: 0,
                    address: ADDRESS,
                },
                [&[0][..], &ADDRESS].concat(),
            ),
            (
                Message::ConnectFailed {
                    address_type: 0,
                    address: ADDRESS,
                    status: 5,
                },
                [&[0][..], &ADDRESS, &[5]].concat(),
            ),
            (
                Message::LinkWeak {
                    transport: Transport::Classic,
                    address: ADDRESS,
                    rssi: -88,
                    seconds: 10,
                },
                [&[1][..], &ADDRESS, &[0xA8, 10]].concat(),
            ),
            (
                Message::Handoff {
                    transport: Transport::Le,
                    address: ADDRESS,
                    rssi: -82,
                    seconds: 30,
                },
                [&[2][..], &ADDRESS, &[0xAE, 30]].concat(),
            ),
        ];
        for (kind, (message, payload)) in (0x40..).zip(messages) {
            assert_eq!(message.kind(), kind);
            assert_eq!(message.encode().unwrap(), payload, "{message:?}");
            assert_eq!(Message::decode(kind, &payload).unwrap(), message);
            assert!(Message::decode(kind, &payload[..payload.len() - 1]).is_err());
        }
    }

    #[test]
    fn identity_messages_match_the_layout_and_hide_keys() {
        let report = Message::Identity(NodeIdentity {
            active: ADDRESS,
            factory: [1, 2, 3, 4, 5, 6],
            flags: 3,
            bonds: 7,
        });
        let payload = report.encode().unwrap();
        assert_eq!(payload.len(), 14);
        assert_eq!(Message::decode(kind::IDENTITY, &payload).unwrap(), report);
        assert!(Message::decode(kind::IDENTITY, &payload[..13]).is_err());
        assert_eq!(Message::IdentityGet.kind(), 0x47);
        assert!(Message::IdentityGet.encode().unwrap().is_empty());

        let mut bytes = ADDRESS.to_vec();
        bytes.extend_from_slice(&[0x5A; 32]);
        let Message::IdentityRecord(Some(identity)) =
            Message::decode(kind::IDENTITY_RECORD, &bytes).unwrap()
        else {
            panic!("not an identity record");
        };
        assert_eq!(identity.address(), ADDRESS);
        assert_eq!(identity.as_bytes().as_slice(), bytes.as_slice());
        for shown in [
            format!("{identity:?}"),
            format!("{:?}", Message::IdentityPush(identity.clone())),
            format!("{:?}", Message::IdentityRecord(Some(identity.clone()))),
        ] {
            assert!(shown.contains("98:B6:E9:01:02:7C"), "{shown}");
            assert!(
                !shown.contains("5A") && !shown.contains("90"),
                "no key: {shown}"
            );
        }
        let push = Message::IdentityPush(identity);
        assert_eq!(push.kind(), 0x49);
        assert_eq!(push.encode().unwrap(), bytes);
        assert_eq!(Message::decode(kind::IDENTITY_PUSH, &bytes).unwrap(), push);

        // Empty: keys not ready (a record only). Short or all-zero: refused.
        assert_eq!(
            Message::decode(kind::IDENTITY_RECORD, &[]).unwrap(),
            Message::IdentityRecord(None)
        );
        assert!(Message::IdentityRecord(None).encode().unwrap().is_empty());
        assert!(Message::decode(kind::IDENTITY_PUSH, &[]).is_err());
        assert!(Message::decode(kind::IDENTITY_RECORD, &bytes[..37]).is_err());
        assert!(matches!(
            Message::decode(kind::IDENTITY_RECORD, &[0; 38]),
            Err(MessageError::Malformed { .. })
        ));
        // Longer (a later firmware's): the first 38 bytes.
        let mut longer = bytes.clone();
        longer.push(9);
        assert!(matches!(
            Message::decode(kind::IDENTITY_RECORD, &longer).unwrap(),
            Message::IdentityRecord(Some(i)) if i.as_bytes().as_slice() == bytes.as_slice()
        ));
        assert_eq!(
            Message::decode(kind::IDENTITY_PUSHED, &[3]).unwrap(),
            Message::IdentityPushed { status: 3 }
        );
    }

    #[test]
    fn dev_drop_messages_match_the_layout() {
        let drop = Message::DevDrop { address: ADDRESS };
        assert_eq!(drop.kind(), 0x4B);
        assert_eq!(drop.encode().unwrap(), ADDRESS);
        assert_eq!(Message::decode(kind::DEV_DROP, &ADDRESS).unwrap(), drop);
        assert!(Message::decode(kind::DEV_DROP, &ADDRESS[..5]).is_err());
        let dropped = Message::DevDropped {
            address: ADDRESS,
            status: 1,
        };
        let payload = [&ADDRESS[..], &[1]].concat();
        assert_eq!(dropped.kind(), 0x4C);
        assert_eq!(dropped.encode().unwrap(), payload);
        assert_eq!(
            Message::decode(kind::DEV_DROPPED, &payload).unwrap(),
            dropped
        );
        assert!(Message::decode(kind::DEV_DROPPED, &ADDRESS).is_err());
    }

    #[test]
    fn unknown_device_messages_match_the_layout() {
        let device = Message::UnknownDevice(UnknownDevice {
            transport: Transport::Classic,
            address_type: 0,
            address: ADDRESS,
            class_of_device: 0x0000_2508,
            appearance: 0,
            seconds: 20,
            name: "Pad".into(),
        });
        let payload = [
            &[1, 0][..],
            &ADDRESS[..],
            &[0x08, 0x25, 0x00, 0, 0, 20, 3],
            b"Pad",
        ]
        .concat();
        assert_eq!(device.kind(), 0x4D);
        assert_eq!(device.encode().unwrap(), payload);
        assert_eq!(
            Message::decode(kind::UNKNOWN_DEVICE, &payload).unwrap(),
            device
        );
        // The name cut short, or no room for its length.
        assert!(Message::decode(kind::UNKNOWN_DEVICE, &payload[..payload.len() - 1]).is_err());
        assert!(Message::decode(kind::UNKNOWN_DEVICE, &payload[..14]).is_err());
        let answer = Message::UnknownAnswer {
            address: ADDRESS,
            allow: true,
        };
        let payload = [&ADDRESS[..], &[1]].concat();
        assert_eq!(answer.kind(), 0x4E);
        assert_eq!(answer.encode().unwrap(), payload);
        assert_eq!(
            Message::decode(kind::UNKNOWN_ANSWER, &payload).unwrap(),
            answer
        );
        assert_eq!(
            Message::UnknownAnswer {
                address: ADDRESS,
                allow: false
            }
            .encode()
            .unwrap()[6],
            0
        );
        assert!(Message::decode(kind::UNKNOWN_ANSWER, &ADDRESS).is_err());
        let bad = [&ADDRESS[..], &[2]].concat();
        assert!(matches!(
            Message::decode(kind::UNKNOWN_ANSWER, &bad),
            Err(MessageError::Malformed { .. })
        ));
    }

    #[test]
    fn node_settings_match_the_layout() {
        // Most devices 4, light on, transmit power -4 dBm.
        let payload = [0x01, 1, 4, 0x02, 1, 1, 0x03, 1, 0xFC];
        let decoded = Message::decode(kind::NODE_SETTINGS, &payload).unwrap();
        assert_eq!(
            decoded,
            Message::NodeSettings(vec![
                NodeSetting::byte(setting::MAX_DEVICES, 4),
                NodeSetting::byte(setting::STATUS_LIGHT, 1),
                NodeSetting::byte(setting::TX_POWER, 0xFC),
            ])
        );
        assert_eq!(decoded.kind(), 0x7F);
        assert_eq!(decoded.encode().unwrap(), payload);
        // Actions: identify 5 s; restart has no value.
        let actions = Message::NodeSettings(vec![
            NodeSetting::byte(setting::IDENTIFY, 5),
            NodeSetting {
                key: setting::RESTART,
                value: Vec::new(),
            },
        ]);
        assert_eq!(actions.encode().unwrap(), [0x80, 1, 5, 0x81, 0]);
        assert_eq!(
            Message::decode(kind::NODE_SETTINGS, &[]).unwrap(),
            Message::NodeSettings(Vec::new())
        );
        assert!(Message::decode(kind::NODE_SETTINGS, &[0x01, 2, 4]).is_err());
        assert!(Message::decode(kind::NODE_SETTINGS, &[0x01]).is_err());
    }

    #[test]
    fn room_names_fit_the_node() {
        // Status page off, room "Hall": key, length, bytes.
        let message = Message::NodeSettings(vec![
            NodeSetting::byte(setting::STATUS_PAGE, 0),
            NodeSetting::room_name("Hall"),
        ]);
        assert_eq!(
            message.encode().unwrap(),
            [0x0C, 1, 0, 0x0D, 4, b'H', b'a', b'l', b'l']
        );
        // No name: an empty value (the node's page says "Blueteeth node …").
        assert_eq!(
            Message::NodeSettings(vec![NodeSetting::room_name("")])
                .encode()
                .unwrap(),
            [0x0D, 0]
        );
        // 32 bytes fit as they are; longer is cut at 32.
        let exact = "a".repeat(MAX_ROOM_NAME);
        assert_eq!(NodeSetting::room_name(&exact).value, exact.as_bytes());
        let long = "b".repeat(40);
        assert_eq!(NodeSetting::room_name(&long).value.len(), MAX_ROOM_NAME);
        // A cut never splits a character: "é" is 2 bytes, so 31 a's and an
        // "é" (33 bytes) keep only the a's.
        let accented = format!("{}é", "a".repeat(31));
        let value = NodeSetting::room_name(&accented).value;
        assert_eq!(value, "a".repeat(31).as_bytes());
        // 8 four-byte characters are 32 bytes; a ninth is dropped whole.
        let wide = "\u{1F3E0}".repeat(9);
        let value = NodeSetting::room_name(&wide).value;
        assert_eq!(value.len(), 32);
        assert_eq!(std::str::from_utf8(&value).unwrap(), "\u{1F3E0}".repeat(8));
        // A space the cut leaves at the end goes; NULs never reach the node.
        let spaced = format!("{} Room", "c".repeat(31));
        assert_eq!(
            NodeSetting::room_name(&spaced).value,
            "c".repeat(31).as_bytes()
        );
        assert_eq!(NodeSetting::room_name("Ki\0tchen").value, b"Kitchen");
    }

    fn sample_slots() -> [SlotInfo; SLOT_COUNT] {
        let mut slots = [SlotInfo::EMPTY; SLOT_COUNT];
        slots[0] = SlotInfo {
            state: 1,
            counter: 0x0102_0304,
            changed_by: SLOT_USB,
            link_fingerprint: [1, 2, 3, 4, 5, 6, 7, 8],
            signing_fingerprint: [9, 10, 11, 12, 13, 14, 15, 16],
        };
        slots[5] = SlotInfo {
            state: 2,
            counter: 7,
            changed_by: 0,
            link_fingerprint: [0xA1; 8],
            signing_fingerprint: [0; 8],
        };
        slots
    }

    #[test]
    fn slot_messages_round_trip() {
        let get = Message::SlotsGet;
        assert_eq!(get.kind(), 0x90);
        assert!(get.encode().unwrap().is_empty());
        assert_eq!(Message::decode(kind::SLOTS_GET, &[]).unwrap(), get);

        let slots = Message::Slots {
            link_slot: 3,
            slots: Box::new(sample_slots()),
        };
        assert_eq!(slots.kind(), 0x91);
        let payload = slots.encode().unwrap();
        assert_eq!(payload.len(), 177);
        assert_eq!(Message::decode(kind::SLOTS, &payload).unwrap(), slots);

        let set = Message::SlotSet {
            slot: 2,
            keys: Box::new(SlotKeys::new([0x31; 32], [0x44; 65])),
        };
        assert_eq!(set.kind(), 0x92);
        let payload = set.encode().unwrap();
        assert_eq!(payload.len(), 98);
        assert_eq!(payload[0], 2);
        assert!(payload[1..33].iter().all(|b| *b == 0x31));
        assert!(payload[33..].iter().all(|b| *b == 0x44));
        assert_eq!(Message::decode(kind::SLOT_SET, &payload).unwrap(), set);
        assert!(Message::decode(kind::SLOT_SET, &payload[..97]).is_err());

        let disable = Message::SlotDisable { slot: 6 };
        assert_eq!(disable.kind(), 0x93);
        assert_eq!(disable.encode().unwrap(), [6]);
        assert_eq!(Message::decode(kind::SLOT_DISABLE, &[6]).unwrap(), disable);
        assert!(Message::decode(kind::SLOT_DISABLE, &[]).is_err());

        let result = Message::SlotResult {
            slot: 4,
            status: 3,
            counter: 0x0A0B_0C0D,
        };
        assert_eq!(result.kind(), 0x94);
        assert_eq!(result.encode().unwrap(), [4, 3, 0x0D, 0x0C, 0x0B, 0x0A]);
        assert_eq!(
            Message::decode(kind::SLOT_RESULT, &[4, 3, 0x0D, 0x0C, 0x0B, 0x0A]).unwrap(),
            result
        );
        assert!(Message::decode(kind::SLOT_RESULT, &[4, 3, 0, 0, 0]).is_err());
    }

    #[test]
    fn slots_entry_layout_and_lengths() {
        let slots = Message::Slots {
            link_slot: SLOT_USB,
            slots: Box::new(sample_slots()),
        };
        let payload = slots.encode().unwrap();
        assert_eq!(payload[0], 0xFE);
        assert_eq!(
            &payload[1..23],
            &[
                1, 0x04, 0x03, 0x02, 0x01, 0xFE, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
                16
            ]
        );
        // Entry 5 starts at 1 + 5 * 22.
        assert_eq!(&payload[111..117], &[2, 7, 0, 0, 0, 0]);

        assert!(Message::decode(kind::SLOTS, &payload[..176]).is_err());
        let mut longer = payload.clone();
        longer.extend_from_slice(&[0xEE; 3]);
        assert_eq!(Message::decode(kind::SLOTS, &longer).unwrap(), slots);
    }

    #[test]
    fn slot_set_debug_hides_keys() {
        let set = Message::SlotSet {
            slot: 1,
            keys: Box::new(SlotKeys::new([0xC7; 32], [0xD9; 65])),
        };
        for shown in [
            format!("{set:?}"),
            format!("{:?}", SlotKeys::new([0xC7; 32], [0xD9; 65])),
        ] {
            assert!(
                !shown.contains("199")
                    && !shown.contains("217")
                    && !shown.contains("C7")
                    && !shown.contains("D9")
                    && !shown.contains("c7")
                    && !shown.contains("d9"),
                "no key in Debug: {shown}"
            );
        }
    }

    #[test]
    fn share_parts_round_trip_and_hide_their_body() {
        for kind in [
            kind::SHARE_DIGEST,
            kind::SHARE_INDEX,
            kind::SHARE_FETCH,
            kind::SHARE_CHANGES,
        ] {
            let part = Message::Share {
                kind,
                version: 1,
                more: true,
                body: ShareBody(b"secret-pairing".to_vec()),
            };
            assert_eq!(part.kind(), kind);
            let payload = part.encode().unwrap();
            assert_eq!(&payload[..2], &[1, 1]);
            assert_eq!(&payload[2..], b"secret-pairing");
            assert_eq!(Message::decode(kind, &payload).unwrap(), part);
            assert!(!format!("{part:?}").contains("secret"), "{part:?}");
        }
        assert!(Message::decode(kind::SHARE_DIGEST, &[1]).is_err());
        let cluster = Message::Cluster {
            version: 1,
            more: true,
            body: ShareBody(br#"{"t":"x"}"#.to_vec()),
        };
        let bytes = cluster.encode().unwrap();
        assert_eq!(Message::decode(kind::CLUSTER, &bytes).unwrap(), cluster);
        assert!(Message::decode(kind::CLUSTER, &[1]).is_err());
        let last = Message::decode(kind::SHARE_CHANGES, &[1, 0]).unwrap();
        assert!(matches!(last, Message::Share { more: false, ref body, .. } if body.0.is_empty()));
    }
}
