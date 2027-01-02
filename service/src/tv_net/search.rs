//! Finding TV boxes on the home network (mDNS, RFC 6762): one question, and
//! the answers of the next moment.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// A kind of service, as it's asked for.
type Service = [&'static str; 3];
const GOOGLE: Service = ["_androidtvremote2", "_tcp", "local"];
const APPLE: Service = ["_companion-link", "_tcp", "local"];
/// Other Apple devices have that service too; a TV's model starts with this.
const APPLE_TV: &str = "AppleTV";
/// In an Apple TV's flags: only people who share its home may pair.
const APPLE_CLOSED: u32 = 0x04;

const MDNS: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
/// How long answers are waited for.
const WAIT: Duration = Duration::from_millis(2500);
/// Asked again after this, in case the first was lost.
const AGAIN: Duration = Duration::from_millis(800);

const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
/// Class IN, and that the answer may come straight here.
const CLASS_IN_UNICAST: u16 = 0x8001;
/// The most names a name may point on to.
const MOST_JUMPS: usize = 16;

/// A box that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its address, and the port it says, if it does.
    pub at: SocketAddr,
    /// What it's called.
    pub name: String,
    /// It lets in only people who share its home.
    pub closed: bool,
}

/// What an answer says of a box.
#[derive(Debug, Default, PartialEq, Eq)]
struct Answer {
    name: String,
    port: u16,
    /// `name=value` each.
    texts: Vec<String>,
}

impl Answer {
    fn text(&self, name: &str) -> Option<&str> {
        let mut all = self.texts.iter().filter_map(|text| text.split_once('='));
        all.find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }
}

fn question(service: Service) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in service {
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

/// What `packet` says of a box with `service`, if it's one that answers.
fn box_in(packet: &[u8], service: Service) -> Option<Answer> {
    let questions = number(packet, 4)?;
    let records = number(packet, 6)? + number(packet, 8)? + number(packet, 10)?;
    let mut at = 12;
    for _ in 0..questions {
        at = name(packet, at)?.1 + 4;
    }
    let mut whole: Option<Vec<String>> = None;
    let mut answer = Answer::default();
    for _ in 0..records {
        let (of, after) = name(packet, at)?;
        let (kind, length) = (number(packet, after)?, number(packet, after + 8)?);
        let data = after + 10;
        at = data + length;
        let kind = u16::try_from(kind).unwrap_or(0);
        if kind == TYPE_PTR && of == service && whole.is_none() {
            let (labels, _) = name(packet, data)?;
            if labels.len() > service.len() {
                answer.name.clone_from(&labels[0]);
                whole = Some(labels);
            }
        } else if kind == TYPE_SRV && whole.as_ref() == Some(&of) {
            answer.port = u16::try_from(number(packet, data + 4)?).ok()?;
        } else if kind == TYPE_TXT && whole.as_ref() == Some(&of) {
            let mut left = packet.get(data..at)?;
            while let Some((length, rest)) = left.split_first() {
                let (text, rest) = rest.split_at_checked(usize::from(*length))?;
                answer.texts.push(String::from_utf8_lossy(text).into());
                left = rest;
            }
        }
    }
    whole.map(|_| answer)
}

/// Asks the home network for `service`, and the box at `host` itself too, and
/// has `take` each answer until it says that's enough, or for some seconds.
fn ask(
    service: Service,
    host: Option<IpAddr>,
    mut take: impl FnMut(IpAddr, Answer) -> bool,
) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let question = question(service);
    let say = || {
        let asked = socket.send_to(&question, MDNS);
        // One beyond a router, or where multicast gets lost.
        let itself = host.map(|host| socket.send_to(&question, (host, MDNS.1)));
        itself.filter(Result::is_ok).unwrap_or(asked)
    };
    say()?;
    let started = Instant::now();
    let mut asked_again = false;
    let mut packet = [0; 4096];
    loop {
        let gone = started.elapsed();
        if gone >= WAIT {
            return Ok(());
        }
        if gone >= AGAIN && !asked_again {
            asked_again = true;
            say()?;
        }
        let left = if asked_again { WAIT } else { AGAIN }.saturating_sub(gone);
        socket.set_read_timeout(Some(left.max(Duration::from_millis(10))))?;
        // An error is a quiet moment, or one answer that went wrong.
        if let Ok((length, from)) = socket.recv_from(&mut packet) {
            if let Some(answer) = box_in(&packet[..length], service) {
                if take(from.ip(), answer) {
                    return Ok(());
                }
            }
        }
    }
}

/// The boxes with Google TV or Android TV that answer now: each one's address
/// and name. Takes some seconds.
///
/// # Errors
/// The network can't be asked.
pub fn search() -> io::Result<BTreeMap<IpAddr, String>> {
    let mut found = BTreeMap::new();
    ask(GOOGLE, None, |from, answer| {
        found.insert(from, answer.name);
        false
    })?;
    Ok(found)
}

/// The Apple TVs that answer now; with `host`, only until the one there does.
///
/// # Errors
/// The network can't be asked.
pub fn apple(host: Option<IpAddr>) -> io::Result<Vec<Found>> {
    let mut found = BTreeMap::new();
    ask(APPLE, host, |from, answer| {
        if let Some(tv) = apple_tv(from, &answer) {
            found.insert(from, tv);
        }
        host.is_some_and(|host| found.contains_key(&host))
    })?;
    Ok(found.into_values().collect())
}

fn apple_tv(from: IpAddr, answer: &Answer) -> Option<Found> {
    let model = answer.text("rpMd")?;
    if answer.port == 0 || !model.starts_with(APPLE_TV) {
        return None;
    }
    let flags = answer.text("rpFl").unwrap_or("0");
    let flags = u32::from_str_radix(flags.trim_start_matches("0x"), 16).unwrap_or(0);
    Some(Found {
        at: SocketAddr::new(from, answer.port),
        name: answer.name.clone(),
        closed: flags & APPLE_CLOSED != 0,
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// An answer whose name ends in a pointer to the question's.
    fn answer() -> Vec<u8> {
        let mut packet = question(GOOGLE);
        packet[2] = 0x84;
        packet[7] = 1; // one answer
        packet.extend([0xC0, 12, 0, 12, 0x80, 1, 0, 0, 0, 120, 0, 10]);
        packet.extend(b"\x07Den Box\xC0\x0C");
        packet
    }

    #[test]
    fn a_boxs_answer_says_its_name() {
        let read = box_in(&answer(), GOOGLE).unwrap();
        assert_eq!((read.name.as_str(), read.port), ("Den Box", 0));
        assert_eq!(box_in(&answer(), APPLE), None);
        assert_eq!(box_in(&question(GOOGLE), GOOGLE), None);
    }

    #[test]
    fn a_broken_answer_is_none() {
        let whole = answer();
        for length in 0..whole.len() {
            assert_eq!(box_in(&whole[..length], GOOGLE), None, "{length}");
        }
        let mut round = question(GOOGLE);
        round[7] = 1;
        let at = u8::try_from(round.len()).unwrap_or(0);
        round.extend([0xC0, at, 0, 12]);
        assert_eq!(box_in(&round, GOOGLE), None, "a name that points at itself");
    }

    /// An Apple device's answer: its name, then its port and texts.
    fn apple_answer(model: &str, flags: &str) -> Vec<u8> {
        let mut packet = question(APPLE);
        packet[2] = 0x84;
        packet[7] = 1;
        packet[11] = 2;
        packet.extend([0xC0, 12, 0, 12, 0x80, 1, 0, 0, 0, 120, 0, 6]);
        let name = u8::try_from(packet.len()).unwrap();
        packet.extend(b"\x03Den\xC0\x0C");
        packet.extend([0xC0, name, 0, 33, 0x80, 1, 0, 0, 0, 120, 0, 9]);
        packet.extend([0, 0, 0, 0, 0xC0, 0x01, 1, b'x', 0]);
        let texts = [format!("rpMd={model}"), format!("rpFl={flags}")];
        let texts = texts.map(|text| {
            let length = u8::try_from(text.len()).unwrap();
            [&[length], text.as_bytes()].concat()
        });
        let texts = texts.concat();
        let length = u8::try_from(texts.len()).unwrap();
        packet.extend([0xC0, name, 0, 16, 0x80, 1, 0, 0, 0, 120, 0, length]);
        packet.extend(texts);
        packet
    }

    #[test]
    fn an_apple_tv_is_told_from_other_apple_devices() {
        let from = IpAddr::from([192, 0, 2, 7]);
        let read = |model: &str, flags: &str| {
            let answer = box_in(&apple_answer(model, flags), APPLE).unwrap();
            apple_tv(from, &answer)
        };
        let tv = read("AppleTV6,2", "0x36782").unwrap();
        assert_eq!(tv.at, SocketAddr::new(from, 0xC001));
        assert_eq!((tv.name.as_str(), tv.closed), ("Den", false));
        assert!(read("AppleTV14,1", "0x627B6").unwrap().closed);
        assert_eq!(read("AudioAccessory5,1", "0x627B2"), None);
        assert_eq!(read("MacBookPro18,3", "0x20000"), None);
    }
}
