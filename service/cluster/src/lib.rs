//! Several Blueteeth computers: joining, sharing and the servers of a cluster.
//!
//! - [`computers`]: several Blueteeth computers: joining one to another, and
//!   main playing a node to each joined computer for the devices routed
//!   there.
//! - [`share`]: shared state between the servers of a cluster: stamped
//!   items, newest wins, catch-up by digest (docs/clustering.md).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

// The parts this one is built on, so that `crate::` finds them everywhere.
pub use blueteeth_config::*;

pub mod computers;
pub mod role;
pub mod share;
