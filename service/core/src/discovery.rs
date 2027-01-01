//! Finding the service when its address changes (protocol/tunnel.md §18):
//! the beacon the service broadcasts so its nodes follow it to a new IPv4
//! address.
//!
//! Every [`BEACON_INTERVAL`], for each node key held here and each of this
//! computer's IPv4 networks, one 39-byte UDP datagram goes to that
//! network's broadcast address (such as `192.168.1.255`), port
//! [`BEACON_PORT`], from this computer's address on it: `RMBB`, version 1,
//! the service's TCP port, the IPv4 address it was sent from, a timestamp
//! (Unix seconds), a random nonce, and a 16-byte tag, HMAC-SHA256 under
//! `K_disc` = HMAC-SHA256(node key, `roamba discovery`) over the node's
//! serial and the beacon's first 23 bytes. The serial isn't sent. Only the
//! node with that key accepts it, and only while its link has been down for
//! 10 s; it then stores the new address (never a new key).
//!
//! The pieces: [`encode_beacon`] and [`open_beacon`] (pure, tested against
//! `protocol/discovery-vectors.txt` like the firmware), [`targets`] (each
//! interface's IPv4 address and its network's broadcast address, listed
//! with `if-addrs`; loopback, link-local, point-to-point, down and virtual
//! adapters skipped, see [`beacon_target`] and [`is_virtual`]),
//! [`store_keys`] (every node key in a [`KeyStore`]) and [`Beaconer`], the
//! sending loop. If the interfaces can't be listed, or none is left, the
//! beacon goes to `255.255.255.255` from the address the system would reach
//! the LAN from ([`lan_addresses`]), as before.
//!
//! # Wiring it (not done here)
//!
//! In `src/bin/blueteeth-service/main.rs`, where the Wi-Fi listener is started with
//! `Listener::start(address, keys, handler)` (`options.keys` is the
//! `Arc<KeyStore>`), and only while `network.wifi_nodes` is on and
//! `network.discovery` asks for it (today's values are `"mdns"` | `"manual"`:
//! `"mdns"` is the automatic one; renaming it `"auto"` is up to the settings
//! owner), start a thread next to the listener and stop it with it:
//!
//! ```no_run
//! use std::sync::atomic::{AtomicBool, Ordering};
//! use std::sync::Arc;
//! use blueteeth::discovery::{store_beacon_keys, Beaconer};
//! use blueteeth::tunnel::keys::KeyStore;
//!
//! # fn wire(keys: Arc<KeyStore>, port: u16) -> std::io::Result<()> {
//! let stop = Arc::new(AtomicBool::new(false));
//! let handle = Beaconer::spawn(stop.clone(), move || store_beacon_keys(&keys), port)?;
//! // ... when Wi-Fi nodes or discovery are switched off, or the port changes:
//! stop.store(true, Ordering::Relaxed);
//! let _ = handle.join(); // returns within about 100 ms
//! # Ok(()) }
//! ```
//!
//! `port` is `network.port`, the TCP port the listener uses. The keys are
//! read again every [`KEY_REFRESH`], so a node set up meanwhile is included
//! without a restart. Nothing here logs a key, a `K_disc` or a tag.
//!
//! When a node follows a beacon, its `node-<serial>.setup` file (see
//! [`KeyStore::set_up_with`]) still names the old address; the next time it
//! is on USB the service sends `NET_SETUP` again, which is harmless.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use log::{debug, warn};
use sha2::Sha256;

use crate::tunnel::keys::{KeyStore, LinkKey};
use crate::tunnel::net::{self, NodeKey, KEY_LEN, SERIAL_LEN};

// =============================================================================
// Constants
// =============================================================================

/// The UDP port nodes listen on for beacons.
pub const BEACON_PORT: u16 = 47131;
/// The first four bytes of a beacon.
pub const BEACON_MAGIC: [u8; 4] = *b"RMBB";
/// The beacon version this code makes.
pub const BEACON_VERSION: u8 = 1;
/// A beacon's nonce.
pub const BEACON_NONCE_LEN: usize = 8;
/// A beacon's tag: the first 16 bytes of the HMAC.
pub const BEACON_TAG_LEN: usize = 16;
/// Everything before the tag.
pub const BEACON_BODY_LEN: usize = 23;
/// A whole beacon.
pub const BEACON_LEN: usize = BEACON_BODY_LEN + BEACON_TAG_LEN;
/// Beacon version 2 (key slots, protocol/tunnel.md §20.3): one byte more,
/// the slot, after the version.
pub const BEACON_VERSION_2: u8 = 2;
/// A version 2 beacon's body and whole length.
pub const BEACON_BODY_LEN_2: usize = BEACON_BODY_LEN + 1;
/// ...
pub const BEACON_LEN_2: usize = BEACON_BODY_LEN_2 + BEACON_TAG_LEN;
/// How often a round of beacons is sent.
pub const BEACON_INTERVAL: Duration = Duration::from_secs(2);
/// How often [`Beaconer::run`] asks for the node keys again.
pub const KEY_REFRESH: Duration = Duration::from_secs(10);

/// The label `K_disc` is made with, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding, and the nodes make the same key.
const KEY_LABEL: &[u8] = b"roamba discovery";
/// Version 2's: K_disc = HMAC-SHA256(the slot's link key, label).
const KEY_LABEL_2: &[u8] = b"blueteeth discovery";
/// How often the loop checks whether it should stop.
const STOP_POLL: Duration = Duration::from_millis(100);

/// Interface names (lowercase, contained) of virtual adapters: hypervisors'
/// host-only and NAT switches, containers, VPN tunnels. No node is on them.
const VIRTUAL_NAMES: &[&str] = &[
    "vethernet",
    "hyper-v",
    "virtualbox",
    "vmware",
    "vmnet",
    "vboxnet",
    "docker",
    "veth",
    "virbr",
    "br-",
    "wsl",
    "tailscale",
    "zerotier",
    "wireguard",
    "openvpn",
    "tap-windows",
    "tun",
    "utun",
    "npcap",
    "loopback",
];

/// MAC address prefixes (OUIs) of virtual adapters: Hyper-V, VirtualBox,
/// VMware, Docker, Parallels, QEMU/KVM.
const VIRTUAL_OUIS: &[[u8; 3]] = &[
    [0x00, 0x15, 0x5D],
    [0x08, 0x00, 0x27],
    [0x0A, 0x00, 0x27],
    [0x00, 0x05, 0x69],
    [0x00, 0x0C, 0x29],
    [0x00, 0x1C, 0x14],
    [0x00, 0x50, 0x56],
    [0x02, 0x42, 0x00],
    [0x00, 0x1C, 0x42],
    [0x52, 0x54, 0x00],
];

// =============================================================================
// Types
// =============================================================================

/// One node's beacon key: its serial and `K_disc`. `Debug` shows only the
/// serial; the key is wiped when dropped.
pub struct BeaconKey {
    serial: [u8; SERIAL_LEN],
    k_disc: [u8; KEY_LEN],
    /// Version 2's key slot; `None` for a version 1 beacon.
    slot: Option<u8>,
}

/// A beacon's fields, once its tag has been checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beacon {
    /// Where the service is: the address and its TCP port.
    pub service: SocketAddrV4,
    /// Seconds on the service's clock (Unix time).
    pub timestamp: u32,
    /// The beacon's random nonce.
    pub nonce: [u8; BEACON_NONCE_LEN],
}

/// Where one interface's beacons go: from its address to its network's
/// broadcast address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// This computer's address on the network: sent from, and put in the
    /// beacon.
    pub from: Ipv4Addr,
    /// The network's broadcast address.
    pub to: Ipv4Addr,
}

/// Sends the beacons: one round every [`BEACON_INTERVAL`] to each of this
/// computer's IPv4 networks.
#[derive(Default)]
pub struct Beaconer {
    /// The socket for each address sent from, kept while the address is.
    sockets: Vec<(Ipv4Addr, UdpSocket)>,
    /// The keys from the last refresh.
    keys: Vec<BeaconKey>,
    /// When the keys were last read.
    keys_read: Option<Instant>,
}

// =============================================================================
// Helpers
// =============================================================================

/// HMAC-SHA256(key, data).
fn hmac(key: &[u8], data: &[&[u8]]) -> [u8; 32] {
    // HMAC takes a key of any length, so this can't fail.
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
        return [0; 32];
    };
    for part in data {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// Whether an address could be a service's: not `0.x`, loopback, or
/// multicast, reserved or broadcast (224 and up). The node refuses others.
fn usable(address: Ipv4Addr) -> bool {
    let first = address.octets()[0];
    first != 0 && first != 127 && first < 224
}

fn tag(key: &BeaconKey, body: &[u8]) -> [u8; BEACON_TAG_LEN] {
    let mut full = hmac(&key.k_disc, &[&key.serial, body]);
    let mut tag = [0; BEACON_TAG_LEN];
    tag.copy_from_slice(&full[..BEACON_TAG_LEN]);
    full.fill(0);
    tag
}

/// Compares in time that doesn't depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn now_seconds() -> Option<u32> {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    u32::try_from(seconds).ok()
}

fn random_nonce() -> Option<[u8; BEACON_NONCE_LEN]> {
    let mut nonce = [0; BEACON_NONCE_LEN];
    getrandom::fill(&mut nonce).ok()?;
    Some(nonce)
}

fn broadcast_socket(from: Ipv4Addr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddrV4::new(from, 0))?;
    socket.set_broadcast(true)?;
    Ok(socket)
}

// =============================================================================
// Public API: the beacon
// =============================================================================

impl BeaconKey {
    /// The beacon key for a node: `K_disc` from its key, and its serial
    /// (the 16 ASCII characters of its hello). `None` for another serial.
    #[must_use]
    pub fn new(serial: &str, key: &NodeKey) -> Option<Self> {
        let serial: [u8; SERIAL_LEN] = serial.as_bytes().try_into().ok()?;
        if !serial.iter().all(u8::is_ascii_alphanumeric) {
            return None;
        }
        Some(Self {
            serial,
            k_disc: hmac(key.as_bytes(), &[KEY_LABEL]),
            slot: None,
        })
    }

    /// The version 2 beacon key for a node on key slots (§20.3): `K_disc`
    /// from the slot's link key (`key`), for beacons naming `slot`. `None`
    /// for another serial or a slot over 7.
    #[must_use]
    pub fn new_v2(serial: &str, key: &NodeKey, slot: u8) -> Option<Self> {
        if slot >= 8 {
            return None;
        }
        let mut made = Self::new(serial, key)?;
        made.k_disc.fill(0);
        made.k_disc = hmac(key.as_bytes(), &[KEY_LABEL_2]);
        made.slot = Some(slot);
        Some(made)
    }

    /// The node's serial.
    #[must_use]
    pub fn serial(&self) -> &str {
        // Checked ASCII in `new`.
        std::str::from_utf8(&self.serial).unwrap_or("")
    }
}

impl fmt::Debug for BeaconKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BeaconKey")
            .field("serial", &self.serial())
            .finish_non_exhaustive()
    }
}

impl Drop for BeaconKey {
    fn drop(&mut self) {
        self.k_disc.fill(0);
    }
}

/// The beacon for one node (§18): version 1 (39 bytes), or version 2 (40
/// bytes, §20.3) for a key made with [`BeaconKey::new_v2`].
#[must_use]
pub fn encode_beacon(
    key: &BeaconKey,
    service: SocketAddrV4,
    timestamp: u32,
    nonce: [u8; BEACON_NONCE_LEN],
) -> Vec<u8> {
    let mut beacon = BEACON_MAGIC.to_vec();
    match key.slot {
        Some(slot) => beacon.extend_from_slice(&[BEACON_VERSION_2, slot]),
        None => beacon.push(BEACON_VERSION),
    }
    beacon.extend_from_slice(&service.port().to_le_bytes());
    beacon.extend_from_slice(&service.ip().octets());
    beacon.extend_from_slice(&timestamp.to_le_bytes());
    beacon.extend_from_slice(&nonce);
    let tag = tag(key, &beacon);
    beacon.extend_from_slice(&tag);
    beacon
}

/// A beacon as the node with this key reads it: its fields if the layout,
/// version (that of the key), slot, port, address and tag are right (§18
/// rules 1 and 2, §20.3), else `None`. Freshness (rule 3) is the node's.
#[must_use]
pub fn open_beacon(key: &BeaconKey, bytes: &[u8]) -> Option<Beacon> {
    if bytes.len() < 5 || bytes[0..4] != BEACON_MAGIC {
        return None;
    }
    let (body_len, at) = match (bytes[4], key.slot) {
        (BEACON_VERSION, None) if bytes.len() == BEACON_LEN => (BEACON_BODY_LEN, 5),
        (BEACON_VERSION_2, Some(slot)) if bytes.len() == BEACON_LEN_2 && bytes[5] == slot => {
            (BEACON_BODY_LEN_2, 6)
        }
        _ => return None,
    };
    let port = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let address = Ipv4Addr::new(bytes[at + 2], bytes[at + 3], bytes[at + 4], bytes[at + 5]);
    if port == 0 || !usable(address) {
        return None;
    }
    if !same(&tag(key, &bytes[..body_len]), &bytes[body_len..]) {
        return None;
    }
    let mut nonce = [0; BEACON_NONCE_LEN];
    nonce.copy_from_slice(&bytes[at + 10..at + 18]);
    Some(Beacon {
        service: SocketAddrV4::new(address, port),
        timestamp: u32::from_le_bytes([bytes[at + 6], bytes[at + 7], bytes[at + 8], bytes[at + 9]]),
        nonce,
    })
}

// =============================================================================
// Public API: addresses and keys
// =============================================================================

/// The one address the system would reach the LAN from ([`net::lan_ipv4`],
/// which sends nothing), when it is usable: where beacons come from when
/// the interfaces can't be listed. Empty without a network.
#[must_use]
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    net::lan_ipv4().filter(|a| usable(*a)).into_iter().collect()
}

/// The broadcast address of the network `ip` is on, with `netmask`: every
/// host bit set.
#[must_use]
pub fn directed_broadcast(ip: Ipv4Addr, netmask: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(netmask))
}

/// Where an interface with `ip` and `netmask` sends beacons, if it can:
/// not for an unusable address (loopback, `0.x`, multicast and up),
/// link-local (169.254/16, where a node never is) or a network too small
/// to have a broadcast address (/31, /32), nor for a netmask that isn't
/// one.
#[must_use]
pub fn beacon_target(ip: Ipv4Addr, netmask: Ipv4Addr) -> Option<Target> {
    let mask = u32::from(netmask);
    let contiguous = mask.leading_ones() + mask.trailing_zeros() == 32;
    if !usable(ip) || ip.is_link_local() || !contiguous || mask.leading_ones() > 30 {
        return None;
    }
    let to = directed_broadcast(ip, netmask);
    (to != ip).then_some(Target { from: ip, to })
}

/// Whether an interface looks virtual, by its name (on Windows the name
/// shown in Network Connections) or its MAC address's maker: no node is
/// on those.
#[must_use]
pub fn is_virtual(name: &str, mac: Option<[u8; 6]>) -> bool {
    let name = name.to_ascii_lowercase();
    VIRTUAL_NAMES.iter().any(|v| name.contains(v))
        || mac.is_some_and(|m| VIRTUAL_OUIS.iter().any(|oui| m[..3] == oui[..]))
}

/// Each up, non-virtual interface with an IPv4 address, and where beacons go
/// from it. None if they can't be listed.
fn lan_interfaces() -> Vec<(if_addrs::Interface, Target)> {
    let all = if_addrs::get_if_addrs().unwrap_or_else(|e| {
        debug!("discovery: can't list the network interfaces: {e}");
        Vec::new()
    });
    all.into_iter()
        .filter(|i| i.is_oper_up() && !i.is_p2p() && !i.is_loopback())
        .filter(|i| !is_virtual(&i.name, i.mac_addr().map(|m| m.0)))
        .filter_map(|i| {
            let target = match &i.addr {
                if_addrs::IfAddr::V4(v4) => beacon_target(v4.ip, v4.netmask)?,
                if_addrs::IfAddr::V6(_) => return None,
            };
            Some((i, target))
        })
        .collect()
}

/// The network cards this computer is on a network with now: each one's name,
/// and its number in the system.
#[must_use]
pub fn lan_cards() -> Vec<(String, Option<u32>)> {
    let all = lan_interfaces().into_iter();
    all.map(|(card, _)| (card.name, card.index)).collect()
}

/// Where this round's beacons go: each up, non-virtual IPv4 interface's
/// [`beacon_target`] (one per address). If the interfaces can't be listed,
/// or none is left, [`lan_addresses`] to `255.255.255.255`.
#[must_use]
pub fn targets() -> Vec<Target> {
    let mut listed = Vec::new();
    for (_, target) in lan_interfaces() {
        if !listed.contains(&target) {
            listed.push(target);
        }
    }
    if !listed.is_empty() {
        return listed;
    }
    lan_addresses()
        .into_iter()
        .map(|from| Target {
            from,
            to: Ipv4Addr::BROADCAST,
        })
        .collect()
}

/// The keys of every node in `store`, by serial: its current one, and those
/// from before it that it may still have. A file that can't be read is skipped
/// (logged without its contents); so are the keys of computers, which don't
/// listen for beacons.
#[must_use]
pub fn store_keys(store: &KeyStore) -> Vec<(String, LinkKey)> {
    let mut all = Vec::new();
    let serials: BTreeSet<String> = store
        .node_serials()
        .into_iter()
        .chain(store.shared_serials())
        .collect();
    for serial in serials {
        match store.link_keys(&serial) {
            Ok(keys) => all.extend(keys.into_iter().map(|key| (serial.clone(), key))),
            Err(e) => warn!("discovery: node {serial}'s key: {e}"),
        }
    }
    all
}

/// The beacon keys for every node in `store` ([`store_keys`]): version 2
/// with the key's slot for a node with key slots (§20: it has spoken link
/// version 3, or the key is for a later slot), version 1 for the others.
#[must_use]
pub fn store_beacon_keys(store: &KeyStore) -> Vec<BeaconKey> {
    let all = store_keys(store);
    // One that has this server's own key hears that. Others may have any.
    let has_own: BTreeSet<&str> = all
        .iter()
        .filter(|(serial, link)| link.current && store.is_proven(serial, &link.key))
        .map(|(serial, _)| serial.as_str())
        .collect();
    all.iter()
        .filter(|(serial, link)| link.current || !has_own.contains(serial.as_str()))
        .filter_map(|(serial, link)| {
            // Only a node with key slots can have a key for a slot other than
            // the first, and it checks a version 1 beacon against that one.
            if link.slot != 0 || store.link_version_seen(serial) >= 3 {
                BeaconKey::new_v2(serial, &link.key, link.slot)
            } else {
                BeaconKey::new(serial, &link.key)
            }
        })
        .collect()
}

// =============================================================================
// Public API: sending
// =============================================================================

impl Beaconer {
    /// A beaconer with no sockets or keys yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `run` on a new thread named `blueteeth-beacon`.
    ///
    /// # Errors
    /// If the thread can't be started.
    pub fn spawn<K>(stop: Arc<AtomicBool>, keys: K, port: u16) -> io::Result<JoinHandle<()>>
    where
        K: FnMut() -> Vec<BeaconKey> + Send + 'static,
    {
        thread::Builder::new()
            .name("blueteeth-beacon".into())
            .spawn(move || Self::new().run(&stop, keys, port))
    }

    /// Sends a round of beacons every [`BEACON_INTERVAL`] until `stop` is
    /// set (checked every 100 ms). `keys` gives every node's beacon key
    /// (see [`store_beacon_keys`]) and is asked again every [`KEY_REFRESH`]; `port`
    /// is the TCP port nodes connect to. Failures are logged and retried
    /// next round; this never returns early.
    pub fn run(&mut self, stop: &AtomicBool, mut keys: impl FnMut() -> Vec<BeaconKey>, port: u16) {
        while !stop.load(Ordering::Relaxed) {
            let due = self
                .keys_read
                .is_none_or(|read| read.elapsed() >= KEY_REFRESH);
            if due {
                self.keys = keys();
                self.keys_read = Some(Instant::now());
            }
            let targets: Vec<(Ipv4Addr, SocketAddr)> = targets()
                .iter()
                .map(|t| (t.from, SocketAddr::from((t.to, BEACON_PORT))))
                .collect();
            self.send_round(&targets, port);
            let until = Instant::now() + BEACON_INTERVAL;
            while !stop.load(Ordering::Relaxed) && Instant::now() < until {
                thread::sleep(STOP_POLL.min(until.saturating_duration_since(Instant::now())));
            }
        }
    }

    /// Replaces the keys (serials that aren't 16 characters are skipped).
    pub fn set_keys(&mut self, keys: &[(String, NodeKey)]) {
        self.keys = keys
            .iter()
            .filter_map(|(serial, key)| {
                let made = BeaconKey::new(serial, key);
                if made.is_none() {
                    debug!("discovery: node {serial:?} has no beacon (serial isn't 16 characters)");
                }
                made
            })
            .collect();
        self.keys_read = Some(Instant::now());
    }

    /// Sends one beacon per key for each `(from, to)` in `targets`: from
    /// that address (which the beacon names) to that one. Returns how many
    /// went. Sockets for addresses no longer given are closed.
    pub fn send_round(&mut self, targets: &[(Ipv4Addr, SocketAddr)], port: u16) -> usize {
        self.sockets
            .retain(|(a, _)| targets.iter().any(|(from, _)| from == a));
        if self.keys.is_empty() {
            return 0;
        }
        let Some(timestamp) = now_seconds() else {
            warn!("discovery: the clock is before 1970 or after 2106; no beacons");
            return 0;
        };
        let mut sent = 0;
        for &(address, target) in targets {
            if !self.sockets.iter().any(|(a, _)| *a == address) {
                match broadcast_socket(address) {
                    Ok(socket) => self.sockets.push((address, socket)),
                    Err(e) => {
                        warn!("discovery: can't send beacons from {address}: {e}");
                        continue;
                    }
                }
            }
            let Some((_, socket)) = self.sockets.iter().find(|(a, _)| *a == address) else {
                continue;
            };
            let service = SocketAddrV4::new(address, port);
            for key in &self.keys {
                let Some(nonce) = random_nonce() else {
                    warn!("discovery: no random numbers; no beacons this round");
                    return sent;
                };
                match socket.send_to(&encode_beacon(key, service, timestamp, nonce), target) {
                    Ok(_) => sent += 1,
                    Err(e) => debug!("discovery: beacon from {address} not sent: {e}"),
                }
            }
        }
        sent
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::fs;

    const VECTORS: &str = include_str!("../../../protocol/discovery-vectors.txt");

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex in vectors"))
            .collect()
    }

    fn node_key(text: &str) -> NodeKey {
        NodeKey::from_bytes(hex(text).try_into().unwrap())
    }

    #[test]
    fn the_vectors_match() {
        let (mut kdiscs, mut beacons, mut rejects) = (0, 0, 0);
        for line in VECTORS.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["kdisc", key, k_disc] => {
                    let beacon_key = BeaconKey::new("0000000000000000", &node_key(key)).unwrap();
                    assert_eq!(beacon_key.k_disc.to_vec(), hex(k_disc));
                    kdiscs += 1;
                }
                ["beacon", name, serial, key, address, port, timestamp, nonce, bytes] => {
                    let key = BeaconKey::new(serial, &node_key(key)).unwrap();
                    let service =
                        SocketAddrV4::new(address.parse().unwrap(), port.parse().unwrap());
                    let timestamp: u32 = timestamp.parse().unwrap();
                    let nonce: [u8; 8] = hex(nonce).try_into().unwrap();
                    let made = encode_beacon(&key, service, timestamp, nonce);
                    assert_eq!(made.to_vec(), hex(bytes), "{name}");
                    let opened = open_beacon(&key, &made).expect(name);
                    assert_eq!(
                        opened,
                        Beacon {
                            service,
                            timestamp,
                            nonce
                        },
                        "{name}"
                    );
                    beacons += 1;
                }
                ["reject", name, serial, key, bytes] => {
                    let key = BeaconKey::new(serial, &node_key(key)).unwrap();
                    assert_eq!(open_beacon(&key, &hex(bytes)), None, "{name}");
                    rejects += 1;
                }
                [] => {}
                [first, ..] if first.starts_with('#') => {}
                other => panic!("unknown vector line {other:?}"),
            }
        }
        assert_eq!((kdiscs, beacons), (2, 3));
        assert!(rejects >= 10);
    }

    #[test]
    fn the_slot_vectors_match() {
        const SLOT_VECTORS: &str = include_str!("../../../protocol/slot-vectors.txt");
        let (mut beacons, mut rejects) = (0, 0);
        for line in SLOT_VECTORS.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["beacon2", serial, key, slot, address, port, timestamp, nonce, bytes] => {
                    let slot: u8 = slot.parse().unwrap();
                    let key = BeaconKey::new_v2(serial, &node_key(key), slot).unwrap();
                    let service =
                        SocketAddrV4::new(address.parse().unwrap(), port.parse().unwrap());
                    let timestamp: u32 = timestamp.parse().unwrap();
                    let nonce: [u8; 8] = hex(nonce).try_into().unwrap();
                    let made = encode_beacon(&key, service, timestamp, nonce);
                    assert_eq!(made.len(), BEACON_LEN_2);
                    assert_eq!(made, hex(bytes));
                    assert_eq!(
                        open_beacon(&key, &made),
                        Some(Beacon {
                            service,
                            timestamp,
                            nonce
                        })
                    );
                    beacons += 1;
                }
                ["reject2", serial, key, slot, bytes] => {
                    let key =
                        BeaconKey::new_v2(serial, &node_key(key), slot.parse().unwrap()).unwrap();
                    assert_eq!(open_beacon(&key, &hex(bytes)), None, "{line}");
                    rejects += 1;
                }
                [] => {}
                [first, ..] if first.starts_with('#') => {}
                ["v3keys", ..] => {}
                other => panic!("unknown slot vector line {other:?}"),
            }
        }
        assert_eq!(beacons, 2);
        assert_eq!(rejects, 5);
        // A node has slots 0-7 only.
        assert!(
            BeaconKey::new_v2("E6614C311B7A8B2C", &NodeKey::from_bytes([1; KEY_LEN]), 8).is_none()
        );
    }

    #[test]
    fn serials_must_be_sixteen_characters_and_debug_hides_the_key() {
        let key = NodeKey::from_bytes([7; KEY_LEN]);
        assert!(BeaconKey::new("ABC", &key).is_none());
        assert!(BeaconKey::new("E6614C311B7A8B2C0", &key).is_none());
        assert!(BeaconKey::new("E6614C311B7A8B2/", &key).is_none());
        let made = BeaconKey::new("E6614C311B7A8B2C", &key).unwrap();
        assert_eq!(made.serial(), "E6614C311B7A8B2C");
        let shown = format!("{made:?}");
        assert!(shown.contains("E6614C311B7A8B2C"));
        assert!(!shown.contains("k_disc"), "{shown}");
    }

    #[test]
    fn a_round_reaches_each_node_with_its_own_beacon() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let keys = vec![
            (
                "E6614C311B7A8B2C".to_owned(),
                NodeKey::from_bytes([1; KEY_LEN]),
            ),
            (
                "0000000000000001".to_owned(),
                NodeKey::from_bytes([2; KEY_LEN]),
            ),
            ("short".to_owned(), NodeKey::from_bytes([3; KEY_LEN])),
        ];
        let mut beaconer = Beaconer::new();
        beaconer.set_keys(&keys);
        let from = Ipv4Addr::new(127, 0, 0, 1);
        let sent = beaconer.send_round(&[(from, receiver.local_addr().unwrap())], 47130);
        assert_eq!(sent, 2, "the short serial has no beacon");

        let first = BeaconKey::new(&keys[0].0, &keys[0].1).unwrap();
        let second = BeaconKey::new(&keys[1].0, &keys[1].1).unwrap();
        let mut opened = (0, 0);
        for _ in 0..2 {
            let mut buffer = [0; 64];
            let (length, _) = receiver.recv_from(&mut buffer).unwrap();
            assert_eq!(length, BEACON_LEN);
            // Sent from loopback, which a node refuses: check the tag by hand.
            let tag_of = |key: &BeaconKey| tag(key, &buffer[..BEACON_BODY_LEN]);
            if tag_of(&first)[..] == buffer[BEACON_BODY_LEN..length] {
                opened.0 += 1;
            }
            if tag_of(&second)[..] == buffer[BEACON_BODY_LEN..length] {
                opened.1 += 1;
            }
            assert_eq!(&buffer[5..7], &47130u16.to_le_bytes());
            assert_eq!(&buffer[7..11], &[127, 0, 0, 1]);
        }
        assert_eq!(opened, (1, 1));

        // An address no longer given loses its socket.
        assert_eq!(beaconer.send_round(&[], 47130), 0);
        assert!(beaconer.sockets.is_empty());
    }

    #[test]
    fn a_beacon_opens_only_for_its_node() {
        let a = BeaconKey::new("AAAAAAAAAAAAAAAA", &NodeKey::from_bytes([1; KEY_LEN])).unwrap();
        let same_key_other_serial =
            BeaconKey::new("BBBBBBBBBBBBBBBB", &NodeKey::from_bytes([1; KEY_LEN])).unwrap();
        let service: SocketAddrV4 = "192.168.1.20:47130".parse().unwrap();
        let beacon = encode_beacon(&a, service, 5, [9; 8]);
        assert_eq!(open_beacon(&a, &beacon).map(|b| b.service), Some(service));
        assert_eq!(open_beacon(&same_key_other_serial, &beacon), None);
        for i in 0..BEACON_LEN {
            let mut changed = beacon.clone();
            changed[i] ^= 0x40;
            assert_eq!(open_beacon(&a, &changed), None, "byte {i}");
        }
    }

    #[test]
    fn store_keys_lists_every_node_key() {
        let dir = std::env::temp_dir().join(format!("blueteeth-disc-keys-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = KeyStore::new(dir.clone());
        assert!(store_keys(&store).is_empty(), "no folder yet");
        let one = store.key_or_new("E6614C311B7A8B2C").unwrap();
        let two = store.key_or_new("0000000000000001").unwrap();
        fs::write(dir.join("node-0000000000000001.setup"), "1.2.3.4:5\n").unwrap();
        fs::write(dir.join("bonds.bin"), b"x").unwrap();
        let link = |key: &NodeKey, slot, current| LinkKey {
            key: key.clone(),
            slot,
            current,
        };
        assert_eq!(
            store_keys(&store),
            [
                ("0000000000000001".to_owned(), link(&two, 0, true)),
                ("E6614C311B7A8B2C".to_owned(), link(&one, 0, true))
            ]
        );
        // New keys: a node that may not have its new one yet still hears
        // beacons made with the earlier one, in its slot.
        store.mark_speaks_v3("0000000000000001").unwrap();
        store.keep_old_keys(0, true).unwrap();
        store.set_own_slot(3).unwrap();
        let new = NodeKey::from_bytes([5; 32]);
        store.set_slot_key("0000000000000001", &new).unwrap();
        assert_eq!(
            store_keys(&store)[..2],
            [
                ("0000000000000001".to_owned(), link(&new, 3, true)),
                ("0000000000000001".to_owned(), link(&two, 0, false))
            ]
        );
        let beacons = store_beacon_keys(&store);
        let slots: Vec<_> = beacons.iter().map(|b| b.slot).collect();
        assert_eq!(slots, [Some(3), Some(0), None]);
        // Set up over USB by this server, in slot 3, but not linked since:
        // the node would look for a version 1 beacon's key in slot 0.
        store.set_key("0000000000000001", &new).unwrap();
        let slots: Vec<_> = store_beacon_keys(&store).iter().map(|b| b.slot).collect();
        assert_eq!(slots[0], Some(3));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_network_gets_its_own_broadcast_address() {
        let ip = |t: &str| t.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            directed_broadcast(ip("192.168.1.20"), ip("255.255.255.0")),
            ip("192.168.1.255")
        );
        assert_eq!(
            directed_broadcast(ip("10.1.2.3"), ip("255.0.0.0")),
            ip("10.255.255.255")
        );
        assert_eq!(
            directed_broadcast(ip("172.16.5.9"), ip("255.255.240.0")),
            ip("172.16.15.255")
        );
        assert_eq!(
            beacon_target(ip("192.168.1.20"), ip("255.255.255.0")),
            Some(Target {
                from: ip("192.168.1.20"),
                to: ip("192.168.1.255")
            })
        );
        assert_eq!(
            beacon_target(ip("10.0.0.5"), ip("255.255.255.252")),
            Some(Target {
                from: ip("10.0.0.5"),
                to: ip("10.0.0.7")
            }),
            "a /30 has a broadcast address"
        );
        // No broadcast address: /31, /32, or the address is the broadcast.
        assert_eq!(beacon_target(ip("10.0.0.4"), ip("255.255.255.254")), None);
        assert_eq!(
            beacon_target(ip("100.101.1.2"), ip("255.255.255.255")),
            None
        );
        assert_eq!(
            beacon_target(ip("192.168.1.255"), ip("255.255.255.0")),
            None
        );
        // Loopback, link-local and unusable addresses, and masks that aren't.
        assert_eq!(beacon_target(ip("127.0.0.1"), ip("255.0.0.0")), None);
        assert_eq!(beacon_target(ip("169.254.10.1"), ip("255.255.0.0")), None);
        assert_eq!(beacon_target(ip("0.1.2.3"), ip("255.0.0.0")), None);
        assert_eq!(beacon_target(ip("224.0.0.251"), ip("255.255.255.0")), None);
        assert_eq!(beacon_target(ip("192.168.1.20"), ip("255.0.255.0")), None);
        assert_eq!(
            beacon_target(ip("192.168.1.20"), ip("0.0.0.0")),
            Some(Target {
                from: ip("192.168.1.20"),
                to: Ipv4Addr::BROADCAST
            }),
            "a /0 is the whole broadcast"
        );
    }

    #[test]
    fn virtual_adapters_are_told_apart() {
        for name in [
            "vEthernet (WSL (Hyper-V firewall))",
            "VirtualBox Host-Only Network",
            "VMware Network Adapter VMnet8",
            "docker0",
            "virbr0",
            "Tailscale",
            "br-1a2b3c",
            "veth12ab",
        ] {
            assert!(is_virtual(name, None), "{name}");
        }
        for name in ["Wi-Fi", "Ethernet", "Ethernet 2", "eth0", "wlan0", "enp3s0"] {
            assert!(
                !is_virtual(name, Some([0xA4, 0x83, 0xE7, 1, 2, 3])),
                "{name}"
            );
        }
        assert!(is_virtual("Ethernet 3", Some([0x00, 0x15, 0x5D, 1, 2, 3])));
        assert!(is_virtual("Ethernet 4", Some([0x08, 0x00, 0x27, 1, 2, 3])));
        // Whatever is left can send from a usable address.
        assert!(targets().iter().all(|t| usable(t.from)));
    }

    #[test]
    fn unusable_addresses_are_never_sent() {
        assert!(!usable(Ipv4Addr::UNSPECIFIED));
        assert!(!usable(Ipv4Addr::LOCALHOST));
        assert!(!usable(Ipv4Addr::BROADCAST));
        assert!(!usable(Ipv4Addr::new(224, 0, 0, 251)));
        assert!(usable(Ipv4Addr::new(192, 168, 1, 20)));
        assert!(lan_addresses().iter().all(|a| usable(*a)));
    }
}
