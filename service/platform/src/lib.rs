//! The operating system calls of the Blueteeth service and tray that need `unsafe`
//! (docs/CODING_STANDARDS.md §2.3): everything else forbids it.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]
#![warn(clippy::undocumented_unsafe_blocks)]

#[cfg(windows)]
pub mod card;
#[cfg(windows)]
pub mod peer;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod wlan;
