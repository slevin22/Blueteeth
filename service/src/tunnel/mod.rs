//! The tunnel to the nodes (protocol/tunnel.md): framing and messages.
//!
//! - [`frame`]: frames, their checksum, and finding them in a byte stream.
//! - [`message`]: the message payloads.
//!
//! No I/O here: the USB side hands bytes in and takes bytes out. Both modules
//! are tested against the shared vectors in `protocol/vectors.txt`, as is
//! the firmware's C codec.

pub mod frame;
pub mod message;
