//! The tunnel to the nodes (protocol/tunnel.md).
//!
//! - [`frame`]: frames, their checksum, and finding them in a byte stream.
//! - [`message`]: the message payloads.
//! - [`link`]: a node's USB tunnel: opening it, the opening handshake, and
//!   sending and receiving frames.
//!
//! `frame` and `message` do no I/O, and are tested against the shared vectors
//! in `protocol/vectors.txt`, as is the firmware's C codec.

pub mod frame;
pub mod link;
pub mod message;
