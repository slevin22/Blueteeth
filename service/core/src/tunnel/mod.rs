//! The tunnel to the nodes (protocol/tunnel.md).
//!
//! - [`frame`]: frames, their checksum, and finding them in a byte stream.
//! - [`message`]: the message payloads.
//! - [`link`]: a node's tunnel: opening it on USB, the opening handshake,
//!   and sending and receiving frames.
//! - [`net`]: the tunnel over Wi-Fi: the hello, session keys, sealed records
//!   and the listener (§8).
//! - [`keys`]: the nodes' keys for it, kept on this computer.
//! - [`bonds`]: the master copy of the Bluetooth bonds, and keeping every
//!   node's the same (§12).
//! - [`identity`]: the shared Bluetooth identity, and copying it to every
//!   node (§15).
//! - [`input`]: input reports in numbered batches, over UDP where it gets
//!   through (§22).
//! - [`child`]: a node that is a program this service starts (a PC's own
//!   Bluetooth adapter), with the tunnel over its pipes.
//!
//! `frame` and `message` do no I/O, and are tested against the shared vectors
//! in `protocol/vectors.txt`, as is the firmware's C codec.

pub mod bonds;
pub mod child;
pub mod frame;
pub mod identity;
pub mod input;
pub mod keys;
pub mod link;
pub mod message;
pub mod net;
pub mod shared_slot;
