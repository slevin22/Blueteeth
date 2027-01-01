//! The settings file, and the rules in it (automations, rooms, sign-in).
//!
//! - [`mqtt`]: MQTT control with Home Assistant discovery.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

// The parts this one is built on, so that `crate::` finds them everywhere.
pub use blueteeth_devices::*;

pub mod access;
pub mod automation;
pub mod console_names;
pub mod console_wake;
pub mod fields;
pub mod floor_plan;
pub mod id;
pub mod ldap;
pub mod looks;
pub mod mqtt;
pub mod oidc;
pub mod pads_kept;
pub mod places;
pub mod refused;
pub mod sent_keys;
pub mod settings;
pub mod tvs;
pub mod updates;
