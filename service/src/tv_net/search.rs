//! Finding TV boxes on the home network (mDNS, RFC 6762): one question, and
//! the answers of the next moment.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

const SERVICE: [&str; 3] = ["_androidtvremote2", "_tcp", "local"];
const MDNS: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
/// How long answers are waited for.
const WAIT: Duration = Duration::from_millis(2500);
/// Asked again after this, in case the first was lost.
const AGAIN: Duration = Duration::from_millis(800);

const TYPE_PTR: u16 = 12;
/// Class IN, and that the answer may come straight here.
const CLASS_IN_UNICAST: u16 = 0x8001;
/// The most names a name may point on to.
const MOST_JUMPS: usize = 16;

fn question() -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in SERVICE {
        out.push(u8::try_from(label.len()).unwrap_or(0));
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&TYPE_PTR.to_be_bytes());
    out.extend_from_slice(&CLASS_IN_UNICAST.to_be_bytes());
    out
}

fn number(packet: &[u8], at: usize) -> Option<usize> {
    let bytes = packet.get(at..at + 2)?;
    Some(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
}

/// The labels of the name at `at`, and where what follows it starts.
fn name(packet: &[u8], mut at: usize) -> Option<(Vec<String>, usize)> {
    let mut labels = Vec::new();
    let mut after = None;
    let mut jumps = 0;
    loop {
        let length = usize::from(*packet.get(at)?);
        match length {
            0 => return Some((labels, after.unwrap_or(at + 1))),
            1..=63 => {
                let label = packet.get(at + 1..at + 1 + length)?;
                labels.push(String::from_utf8_lossy(label).into_owned());
                at += 1 + length;
            }
            192.. => {
                after.get_or_insert(at + 2);
                at = number(packet, at)? & 0x3FFF;
                jumps += 1;
                if jumps > MOST_JUMPS {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

/// The name of the box that answers with `packet`, if it's one.
fn box_in(packet: &[u8]) -> Option<String> {
    let questions = number(packet, 4)?;
    let records = number(packet, 6)? + number(packet, 8)? + number(packet, 10)?;
    let mut at = 12;
    for _ in 0..questions {
        at = name(packet, at)?.1 + 4;
    }
    for _ in 0..records {
        let (of, after) = name(packet, at)?;
        let (kind, length) = (number(packet, after)?, number(packet, after + 8)?);
        let data = after + 10;
        if kind == usize::from(TYPE_PTR) && of == SERVICE {
            let (mut labels, _) = name(packet, data)?;
            return (labels.len() > SERVICE.len()).then(|| labels.swap_remove(0));
        }
        at = data + length;
    }
    None
}

/// The TV boxes that answer now: each one's address and name. Takes some
/// seconds.
///
/// # Errors
/// The network can't be asked.
pub fn search() -> io::Result<BTreeMap<IpAddr, String>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let question = question();
    socket.send_to(&question, MDNS)?;
    let started = Instant::now();
    let mut asked_again = false;
    let mut found = BTreeMap::new();
    let mut packet = [0; 4096];
    loop {
        let gone = started.elapsed();
        if gone >= WAIT {
            return Ok(found);
        }
        if gone >= AGAIN && !asked_again {
            asked_again = true;
            socket.send_to(&question, MDNS)?;
        }
        let left = if asked_again { WAIT } else { AGAIN }.saturating_sub(gone);
        socket.set_read_timeout(Some(left.max(Duration::from_millis(10))))?;
        // An error is a quiet moment, or one answer that went wrong.
        if let Ok((length, from)) = socket.recv_from(&mut packet) {
            if let Some(name) = box_in(&packet[..length]) {
                found.insert(from.ip(), name);
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer whose name ends in a pointer to the question's.
    fn answer() -> Vec<u8> {
        let mut packet = question();
        packet[2] = 0x84;
        packet[7] = 1; // one answer
        packet.extend([0xC0, 12, 0, 12, 0x80, 1, 0, 0, 0, 120, 0, 10]);
        packet.extend(b"\x07Den Box\xC0\x0C");
        packet
    }

    #[test]
    fn a_boxs_answer_says_its_name() {
        assert_eq!(box_in(&answer()).as_deref(), Some("Den Box"));
        assert_eq!(box_in(&question()), None);
    }

    #[test]
    fn a_broken_answer_is_none() {
        let whole = answer();
        for length in 0..whole.len() {
            assert_eq!(box_in(&whole[..length]), None, "{length}");
        }
        let mut round = question();
        round[7] = 1;
        let at = u8::try_from(round.len()).unwrap_or(0);
        round.extend([0xC0, at, 0, 12]);
        assert_eq!(box_in(&round), None, "a name that points at itself");
    }
}
