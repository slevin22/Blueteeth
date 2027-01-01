//! The link to the nodes, and what the rest of the service needs of the system: files, keys, bytes as text.
//!
//! - [`discovery`]: the beacon nodes find the service by when its address
//!   changes (protocol/tunnel.md §18).
//! - [`firmware`]: node firmware images (`.uf2`) for updates.
//! - [`hex`]: bytes and Bluetooth addresses as text.
//! - [`hid_kind`]: whether a device is a mouse, keyboard, controller or
//!   other, as nodes judge it for moving by device type.
//! - [`hid_report`]: finds the controls in a HID report descriptor.
//! - [`latency`]: report latency from Bluetooth to the host (M3b).
//! - [`ota`]: sending a firmware update to a node over its tunnel.
//! - [`signing`]: this PC's firmware signing key, and signing updates.
//! - [`stall`]: the delay of a node's inputs over the last minute, and
//!   stutters of a Wi-Fi node.
//! - [`tls_client`]: TLS to an LDAP directory or MQTT broker.
//! - [`traits`]: a device's type, model, console and maker, and rules for
//!   all devices that share one.
//! - [`tunnel`]: the protocol between the service and the nodes.
//! - [`wifi_scan`]: when this PC's own Wi-Fi last scanned (a cause of stutter).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod attach_driver;
pub mod computer_id;
pub mod discovery;
pub mod esp_rom;
pub mod fingerprint;
pub mod firmware;
pub mod hex;
pub mod hid_kind;
pub mod hid_report;
pub mod latency;
pub mod linux_attach;
pub mod local_time;
pub mod ota;
pub mod phone;
pub mod private_files;
pub mod report_requests;
pub mod signing;
pub mod stall;
pub mod subnets;
pub mod sync;
pub mod test_data;
pub mod tls_client;
pub mod traits;
pub mod tunnel;
pub mod wake;
pub mod wifi_scan;
pub mod winservice;
