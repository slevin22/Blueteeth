//! MQTT control with Home Assistant discovery (docs/mqtt.md, gui-plan §9).
//!
//! When the `mqtt` settings are on, the service connects to the owner's
//! MQTT broker, says what each node and device is doing, and takes commands
//! back: node Bluetooth on or off, restart, identify, pairing; device
//! reconnect, reconnect Bluetooth and forget. With Home Assistant discovery
//! on, every node and paired device appears in Home Assistant by itself.
//!
//! - [`settings`]: the `mqtt` settings section and its checks.
//! - [`secrets`]: the broker password and the key device ids are made
//!   with, both in the secrets folder, never in `config.toml`.
//! - [`snapshot`]: what is published, read from the same state the window
//!   shows.
//! - [`topics`]: topics and state payloads, and the signal rate limit.
//! - [`discovery`]: Home Assistant discovery messages.
//! - [`commands`]: command topics, and running them through the window's
//!   own code paths and checks.
//! - [`client`]: the connection: its own thread, reconnecting with backoff,
//!   never touching the node threads.
//! - [`web`]: the window's `/api/v1/mqtt` routes (status and password).
//!
//! Nothing here publishes keys, Wi-Fi passwords or network names, the
//! window token, join codes, signing keys or the broker password. Device
//! Bluetooth addresses never leave the service either: topics and Home
//! Assistant ids use a keyed hash of the address ([`secrets::IdKey`]).

pub mod client;
pub mod commands;
pub mod discovery;
pub mod secrets;
pub mod settings;
pub mod snapshot;
pub mod topics;
pub mod web;

#[cfg(test)]
mod fake_broker;

pub use client::start;
pub use settings::MqttSettings;
