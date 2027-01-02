//! The client's end of a WebSocket (RFC 6455), for the TVs whose remotes are
//! one: whole text messages, and the pings that keep it up.

use std::io::{self, ErrorKind};
use std::time::Duration;

use super::duplex::Duplex;

/// The longest message taken.
const MOST: usize = 1024 * 1024;
/// The longest answer to the request that starts it.
const MOST_HEAD: usize = 16 * 1024;

const CONTINUED: u8 = 0;
const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

pub(super) struct WebSocket {
    connection: Duplex,
}

/// What was read and not yet used; whoever reads has it.
#[derive(Default)]
pub(super) struct Unread {
    bytes: Vec<u8>,
    /// The start of a message that comes in parts.
    started: Vec<u8>,
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what.to_owned())
}

pub(super) fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let all = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            let digit = DIGITS[(all >> (18 - 6 * i) & 0x3F) as usize];
            out.push(if i <= three.len() { digit.into() } else { '=' });
        }
    }
    out
}

/// A frame from here: whole, and masked as the client's have to be.
fn frame(kind: u8, body: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | kind];
    match (u8::try_from(body.len()), u16::try_from(body.len())) {
        (Ok(short @ 0..=125), _) => out.push(0x80 | short),
        (_, Ok(length)) => {
            out.push(0x80 | 126);
            out.extend(length.to_be_bytes());
        }
        _ => {
            out.push(0x80 | 127);
            out.extend((body.len() as u64).to_be_bytes());
        }
    }
    out.extend(mask);
    out.extend(body.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

/// The frame at the front of `bytes`, if it's all there: whether it's the
/// last of its message, its kind, where its body is.
fn whole(bytes: &[u8]) -> io::Result<Option<(bool, u8, std::ops::Range<usize>)>> {
    let Some((&[first, second], rest)) = bytes.split_first_chunk() else {
        return Ok(None);
    };
    if second & 0x80 != 0 {
        return Err(wrong("its message is masked"));
    }
    let (at, length) = match second {
        126 => match rest.first_chunk::<2>() {
            Some(length) => (4, u64::from(u16::from_be_bytes(*length))),
            None => return Ok(None),
        },
        127 => match rest.first_chunk::<8>() {
            Some(length) => (10, u64::from_be_bytes(*length)),
            None => return Ok(None),
        },
        short => (2, u64::from(short)),
    };
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    if length > MOST {
        return Err(wrong("its message is too long"));
    }
    let there = bytes.len() >= at + length;
    Ok(there.then_some((first & 0x80 != 0, first & 0x0F, at..at + length)))
}

impl WebSocket {
    /// Asks for `path` of `host`.
    pub(super) fn start(connection: Duplex, host: &str, path: &str) -> io::Result<(Self, Unread)> {
        let mut key = [0; 16];
        getrandom::fill(&mut key).map_err(|e| io::Error::other(e.to_string()))?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            base64(&key)
        );
        connection.send(request.as_bytes())?;
        let mut bytes = Vec::new();
        let end = loop {
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            if bytes.len() > MOST_HEAD {
                return Err(wrong("its answer isn't a WebSocket's"));
            }
            connection.read(&mut bytes)?;
        };
        // What it makes of the key tells caches apart, not TVs: not looked at.
        let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
        let status = head.split_whitespace().nth(1).unwrap_or_default();
        if status != "101" {
            return Err(wrong(&format!("it refused the remote (HTTP {status})")));
        }
        let unread = Unread {
            bytes: bytes.split_off(end),
            started: Vec::new(),
        };
        Ok((Self { connection }, unread))
    }

    pub(super) fn connection(&self) -> &Duplex {
        &self.connection
    }

    fn send(&self, kind: u8, body: &[u8]) -> io::Result<()> {
        let mut mask = [0; 4];
        getrandom::fill(&mut mask).map_err(|e| io::Error::other(e.to_string()))?;
        self.connection.send(&frame(kind, body, mask))
    }

    pub(super) fn say(&self, text: &str) -> io::Result<()> {
        self.send(TEXT, text.as_bytes())
    }

    /// So that a connection that broke is noticed: the other end answers.
    pub(super) fn ping(&self) -> io::Result<()> {
        self.send(PING, &[])
    }

    /// How long [`WebSocket::hear`] waits for anything at all.
    pub(super) fn patience(&self, patience: Duration) -> io::Result<()> {
        self.connection.patience(patience)
    }

    /// The next text message. One thread only.
    pub(super) fn hear(&self, unread: &mut Unread) -> io::Result<String> {
        loop {
            while let Some((last, kind, body)) = whole(&unread.bytes)? {
                let after = body.end;
                let body = unread.bytes[body].to_vec();
                unread.bytes.drain(..after);
                match kind {
                    PING => self.send(PONG, &body)?,
                    CLOSE => return Err(io::Error::new(ErrorKind::UnexpectedEof, "it hung up")),
                    CONTINUED | TEXT => {
                        unread.started.extend(body);
                        if unread.started.len() > MOST {
                            return Err(wrong("its message is too long"));
                        }
                        if last {
                            let text = std::mem::take(&mut unread.started);
                            return Ok(String::from_utf8_lossy(&text).into_owned());
                        }
                    }
                    _ => {}
                }
            }
            self.connection.read(&mut unread.bytes)?;
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_usual_one() {
        for (bytes, wanted) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(base64(bytes.as_bytes()), wanted);
        }
    }

    #[test]
    fn frames_have_the_length_their_body_has() {
        // RFC 6455 §5.7: a masked "Hello".
        let hello = frame(TEXT, b"Hello", [0x37, 0xFA, 0x21, 0x3D]);
        let wanted = [
            0x81, 0x85, 0x37, 0xFA, 0x21, 0x3D, 0x7F, 0x9F, 0x4D, 0x51, 0x58,
        ];
        assert_eq!(hello, wanted);
        assert_eq!(whole(b"\x81\x05Hello").unwrap(), Some((true, TEXT, 2..7)));
        assert_eq!(whole(b"\x81\x05Hell").unwrap(), None);
        assert!(whole(&hello).is_err(), "a TV's aren't masked");
        for length in [126usize, 65_535, 65_536] {
            let mut out = frame(TEXT, &vec![b'x'; length], [0; 4]);
            out[1] &= 0x7F;
            let head = out.len() - length - 4;
            out.drain(head..head + 4); // no mask
            let all = head..head + length;
            assert_eq!(whole(&out).unwrap(), Some((true, TEXT, all)));
        }
        assert!(whole(&[0x81, 127, 255, 255, 255, 255, 255, 255, 255, 255]).is_err());
    }
}
