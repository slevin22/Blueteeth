//! Waking a PC over the network (Wake-on-LAN): its network cards' addresses,
//! read while it's on, and the packet that wakes it. The PC has to allow it,
//! in its firmware and for the card.

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::net::{Ipv4Addr, UdpSocket};

// =============================================================================
// Constants
// =============================================================================

/// More cards than this aren't a PC's own.
const MAX_CARDS: usize = 8;
/// "Discard", where these packets go.
const PORT: u16 = 9;
/// Starts a process with no console window.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// =============================================================================
// Public API
// =============================================================================

/// A program in Windows' own folder.
#[cfg(windows)]
pub(crate) fn system32(program: &str) -> std::path::PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    std::path::PathBuf::from(windows)
        .join("System32")
        .join(program)
}

/// The addresses of this PC's connected network cards.
#[must_use]
pub fn own_cards() -> Vec<String> {
    let mut cards = read_cards();
    cards.sort();
    cards.dedup();
    cards.truncate(MAX_CARDS);
    cards
}

#[cfg(windows)]
fn read_cards() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    let said = std::process::Command::new(system32("getmac.exe"))
        .args(["/fo", "csv", "/nh"])
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    said.map_or_else(
        |_| Vec::new(),
        |out| cards_in(&String::from_utf8_lossy(&out.stdout)),
    )
}

/// From `"00-11-22-33-44-55","\Device\Tcpip_{…}"` lines. One not connected
/// has words, in Windows' language, for its device.
#[cfg(any(windows, test))]
fn cards_in(said: &str) -> Vec<String> {
    said.lines()
        .filter(|line| line.contains("\\Device\\"))
        .filter_map(|line| card(line.split('"').nth(1)?))
        .collect()
}

#[cfg(not(windows))]
fn read_cards() -> Vec<String> {
    let Ok(all) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    all.flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("device").exists()) // a real card
        .filter_map(|path| card(std::fs::read_to_string(path.join("address")).ok()?.trim()))
        .collect()
}

/// `text` as `00:11:22:33:44:55`, if it is a card's address.
#[must_use]
pub fn card(text: &str) -> Option<String> {
    let text = text.replace('-', ":").to_uppercase();
    bytes(&text).filter(|b| b != &[0; 6]).map(|_| text)
}

fn bytes(card: &str) -> Option<[u8; 6]> {
    let mut out = [0; 6];
    let mut parts = card.split(':');
    for byte in &mut out {
        *byte = u8::from_str_radix(parts.next().filter(|p| p.len() == 2)?, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// The packet that wakes the PC with `card`.
fn packet(card: &str) -> Option<Vec<u8>> {
    let card = bytes(card)?;
    let mut packet = vec![0xFF; 6];
    for _ in 0..16 {
        packet.extend(card);
    }
    Some(packet)
}

/// Wakes the PC with `cards`, on every network this one is on: a broadcast
/// leaves by one network only, so one goes from each of its addresses.
///
/// # Errors
/// If nothing could be sent.
pub fn wake(cards: &[String]) -> io::Result<()> {
    let packets: Vec<Vec<u8>> = cards.iter().filter_map(|c| packet(c)).collect();
    if packets.is_empty() {
        return Err(io::Error::other("none of its network cards is known"));
    }
    let mut from: Vec<(Ipv4Addr, Ipv4Addr)> = crate::discovery::targets()
        .into_iter()
        .map(|t| (t.from, t.to))
        .collect();
    if from.is_empty() {
        from.push((Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST));
    }
    let mut result = Err(io::Error::other("this PC is on no network"));
    for (address, to) in from {
        match send(address, to, &packets) {
            Ok(()) => result = Ok(()),
            Err(e) if result.is_err() => result = Err(e),
            Err(_) => {}
        }
    }
    result
}

fn send(from: Ipv4Addr, to: Ipv4Addr, packets: &[Vec<u8>]) -> io::Result<()> {
    let socket = UdpSocket::bind((from, 0))?;
    socket.set_broadcast(true)?;
    for packet in packets {
        socket.send_to(packet, (to, PORT))?;
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_cards_and_the_packet() {
        let said = "\"02-1A-7D-DA-71-13\",\"\\Device\\Tcpip_{A}\"\r\n\"02-1A-7D-DA-71-14\",\"Media disconnected\"\r\n";
        assert_eq!(cards_in(said), ["02:1A:7D:DA:71:13"]);
        assert_eq!(card("00-00-00-00-00-00"), None);
        assert_eq!(card("02:1A:7D:DA:71"), None);
        let packet = packet("02:1A:7D:DA:71:13").unwrap_or_default();
        assert_eq!(packet.len(), 102);
        assert_eq!(&packet[..8], &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 2, 0x1A]);
        assert!(wake(&[]).is_err());
        assert!(send(Ipv4Addr::LOCALHOST, Ipv4Addr::LOCALHOST, &[packet]).is_ok());
    }
}
