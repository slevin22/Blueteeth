//! Blueteeth service library.
//!
//! - [`usbip`]: USB/IP wire format (encode/decode), independent of I/O.
//! - [`descriptors`]: builders for USB descriptors.
//! - [`device`]: a virtual USB device: descriptors, standard and HID control
//!   requests, and interrupt endpoint queues.
//! - [`server`]: a USB/IP server that serves virtual devices to a client such
//!   as usbip-win2 (normally on 127.0.0.1).
//! - [`demo_devices`]: the M2 spike's circle mouse and Xbox 360 pad.
//! - [`tunnel`]: the protocol between the service and the nodes.
//! - [`latency`]: report latency from Bluetooth to the host (M3b).
//! - [`stall`]: the delay of a node's inputs over the last minute, and
//!   stutters of a Wi-Fi node.
//! - [`wifi_scan`]: when this PC's own Wi-Fi last scanned (a cause of stutter).
//! - [`mqtt`]: MQTT control with Home Assistant discovery.
//! - [`passthrough`]: a Bluetooth HID device presented as a USB HID device.
//! - [`hex`]: bytes and Bluetooth addresses as text.
//! - [`hid_kind`]: whether a device is a mouse, keyboard, controller or
//!   other, as nodes judge it for moving by device type.
//! - [`hid_report`]: finds the controls in a HID report descriptor.
//! - [`xbox360`]: the wired Xbox 360 controller Windows knows (XInput).
//! - [`profile`]: how each device is presented: passthrough or a family
//!   profile such as Xbox controllers as Xbox 360 controllers.
//! - [`firmware`]: node firmware images (`.uf2`) for updates.
//! - [`ota`]: sending a firmware update to a node over its tunnel.
//! - [`signing`]: this PC's firmware signing key, and signing updates.
//! - [`tls_client`]: TLS to an LDAP directory or MQTT broker.
//! - [`grace`]: keeping a device's virtual USB device through a short gap
//!   (a handoff between nodes, or a lost link).
//! - [`players`]: player numbers: each gamepad's slot, and attaching
//!   virtual devices in slot order.
//! - [`quick_switch`]: buttons or keys that move devices to the next
//!   computer.
//! - [`traits`]: a device's type, model, console and maker, and rules for
//!   all devices that share one.
//! - [`discovery`]: the beacon nodes find the service by when its address
//!   changes (protocol/tunnel.md §18).
//! - [`computers`]: several Blueteeth computers: joining one to another, and
//!   main playing a node to each joined computer for the devices routed
//!   there.
//! - [`migrate`]: moving the data folders from before the rename to Blueteeth.
//! - [`setup`]: `blueteeth-setup`, the window's own-PC setup steps as commands.
//! - [`share`]: shared state between the servers of a cluster: stamped
//!   items, newest wins, catch-up by digest (docs/clustering.md).
//! - [`web`]: the Blueteeth window: settings, live state, log lines and the
//!   local web server for the page.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod attach_driver;
pub mod automation;
pub mod computers;
pub mod console;
pub mod demo_devices;
pub mod descriptors;
pub mod device;
pub mod discovery;
pub mod esp_rom;
pub mod firmware;
pub mod grace;
pub mod hex;
pub mod hid_kind;
pub mod hid_report;
pub mod host_player;
pub mod latency;
pub mod linux_attach;
pub mod local_time;
pub mod migrate;
pub mod mqtt;
pub mod ota;
pub mod passthrough;
pub mod players;
pub mod plugging;
pub mod private_files;
pub mod profile;
pub mod quick_switch;
pub mod report_requests;
pub mod role;
pub mod server;
pub mod setup;
pub mod share;
pub mod signing;
pub mod stall;
mod sync;
pub mod test_data;
pub mod tls_client;
pub mod touch_mouse;
pub mod touchpad;
pub mod traits;
pub mod tunnel;
pub mod updates;
pub mod upgrade;
pub mod usbip;
pub mod wake;
pub mod web;
pub mod wifi_quiet;
pub mod wifi_scan;
pub mod winservice;
pub mod xbox360;
