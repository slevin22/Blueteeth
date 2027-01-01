//! Blueteeth service library.
//!
//! - [`mqtt`]: MQTT control with Home Assistant discovery.
//! - [`migrate`]: moving the data folders from before the rename to Blueteeth.
//! - [`setup`]: `blueteeth-setup`, the window's own-PC setup steps as commands.
//! - [`tv_net`]: a TV box's remote over the home network.
//! - [`web`]: the Blueteeth window: settings, live state, log lines and the
//!   local web server for the page.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

// The other parts of the service (service/core, devices, config and cluster), as
// if they were modules of this one.
pub use blueteeth_cluster::*;

pub mod migrate;
pub mod mqtt;
pub mod setup;
pub mod tv_net;
pub mod updates;
pub mod upgrade;
pub mod web;
pub mod wifi_quiet;
