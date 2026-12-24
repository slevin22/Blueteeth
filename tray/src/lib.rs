//! Blueteeth tray icon (plan §4.2): shows at a glance whether the service is
//! running and what is connected, and opens the service's local web page.
//!
//! The tray is a separate program from the service: a Windows service runs in
//! a session with no desktop, so it can't show an icon itself. The tray only
//! reads the service's status API; everything else happens in the web page.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod client;
pub mod icon;
pub mod menu_model;
pub mod notify;
pub mod platform;
pub mod popup;
pub mod programs;
pub mod rename;
pub mod renewal;
pub mod settings;
pub mod status;
pub mod token;
