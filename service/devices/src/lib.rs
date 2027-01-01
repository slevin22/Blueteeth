//! Virtual USB devices and how each Bluetooth device is presented, on PCs and consoles.
//!
//! - [`demo_devices`]: the M2 spike's circle mouse and Xbox 360 pad.
//! - [`descriptors`]: builders for USB descriptors.
//! - [`device`]: a virtual USB device: descriptors, standard and HID control
//!   requests, and interrupt endpoint queues.
//! - [`grace`]: keeping a device's virtual USB device through a short gap
//!   (a handoff between nodes, or a lost link).
//! - [`passthrough`]: a Bluetooth HID device presented as a USB HID device.
//! - [`players`]: player numbers: each gamepad's slot, and attaching
//!   virtual devices in slot order.
//! - [`profile`]: how each device is presented: passthrough or a family
//!   profile such as Xbox controllers as Xbox 360 controllers.
//! - [`quick_switch`]: buttons or keys that move devices to the next
//!   computer.
//! - [`server`]: a USB/IP server that serves virtual devices to a client such
//!   as usbip-win2 (normally on 127.0.0.1).
//! - [`sound`]: the sound card Bluetooth headphones are.
//! - [`tv`]: devices as the remote, mouse or game controller of a TV box.
//! - [`usbip`]: USB/IP wire format (encode/decode), independent of I/O.
//! - [`xbox360`]: the wired Xbox 360 controller Windows knows (XInput).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

// The parts this one is built on, so that `crate::` finds them everywhere.
pub use blueteeth_core::*;

pub mod console;
pub mod demo_devices;
pub mod descriptors;
pub mod device;
pub mod extra_keys;
pub mod grace;
pub mod host_player;
pub mod pads;
pub mod passthrough;
pub mod phone_pad;
pub mod players;
pub mod plugging;
pub mod profile;
pub mod quick_switch;
pub mod server;
pub mod sound;
pub mod touch_mouse;
pub mod touchpad;
pub mod tv;
pub mod usbip;
pub mod xbox360;
