//! Who on the network may connect, by subnet (docs/network-access.md).
//!
//! [`admitted`] is the one rule, the same for the window and for nodes and
//! other servers: this computer itself always; then a blocked subnet never,
//! an allowed one always, and anyone else by [`Rules::only_local`]: only from
//! the subnets this computer is on, or from any private address.
//!
//! It keeps strangers from knocking. It doesn't replace the sign-in and the
//! link keys: an address can be made up on the same network.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::warn;
use serde::{Deserialize, Serialize};

// =============================================================================
// Constants
// =============================================================================

/// How long what was read of this computer's subnets is used. A refusal
/// looks again sooner: the network may just have changed.
const OWN_VALID: Duration = Duration::from_secs(30);
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// Refused addresses shown in the window.
const MOST_REFUSED: usize = 12;
/// Refused addresses remembered, so one that keeps trying is logged once.
const REMEMBERED: usize = 256;
/// Tailscale's and carriers' shared addresses: a VPN's computers have
/// single ones of these, without a subnet.
const SHARED: Subnet = Subnet {
    base: 0x6440_0000,
    bits: 10,
};

// =============================================================================
// Types
// =============================================================================

/// An IPv4 subnet, `192.168.1.0/24`; one address is a `/32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Subnet {
    base: u32,
    bits: u8,
}

/// Whose connections are let in.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    /// Only from this computer's own subnets, else from any private address.
    pub only_local: bool,
    /// Also from these.
    pub allow: Vec<Subnet>,
    /// Never from these, whatever else says so.
    pub block: Vec<Subnet>,
    /// The other servers of the cluster, let in unless blocked.
    pub servers: Vec<IpAddr>,
}

/// Why a connection was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Its subnet is blocked.
    Blocked,
    /// It's from another subnet than this computer's.
    NotLocal,
}

/// What a connection was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Door {
    /// The window, from a browser.
    Window,
    /// A node or another server.
    Link,
}

/// An address that was refused.
#[derive(Debug, Clone)]
pub struct Refused {
    /// Where it came from.
    pub ip: Ipv4Addr,
    /// What for, the last time.
    pub door: Door,
    /// Why, the last time.
    pub why: Why,
    /// How often.
    pub times: u32,
    /// When, the last time.
    pub at: Instant,
}

/// Where this computer is.
#[derive(Debug, Clone, Default)]
struct Own {
    /// The private subnets it's on.
    subnets: Vec<Subnet>,
    /// Its own addresses.
    addresses: Vec<Ipv4Addr>,
}

/// Lets connections in by the rules, and remembers whom it refused.
#[derive(Default)]
pub struct Gate {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    own: Own,
    looked: Option<Instant>,
    /// Newest last.
    refused: VecDeque<Refused>,
}

// =============================================================================
// Public API
// =============================================================================

impl Subnet {
    /// The subnet of `bits` that `ip` is in.
    #[must_use]
    pub fn of(ip: Ipv4Addr, bits: u8) -> Self {
        let bits = bits.min(32);
        let base = u32::from(ip) & Self::mask(bits);
        Self { base, bits }
    }

    /// Whether `ip` is in it.
    #[must_use]
    pub fn contains(self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & Self::mask(self.bits) == self.base
    }

    /// The subnet to offer for letting `ip` in: its home-sized one, or all
    /// of the shared addresses that VPNs such as Tailscale use.
    #[must_use]
    pub fn around(ip: Ipv4Addr) -> Self {
        if SHARED.contains(ip) {
            SHARED
        } else {
            Self::of(ip, 24)
        }
    }

    fn mask(bits: u8) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(bits.min(32)))
            .unwrap_or(0)
    }
}

impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", Ipv4Addr::from(self.base), self.bits)
    }
}

impl FromStr for Subnet {
    type Err = String;

    /// `192.168.1.0/24`, or an address alone. Bits after the prefix are
    /// dropped, as people type their own address with it.
    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (ip, bits) = text.split_once('/').unwrap_or((text, "32"));
        let bits = bits.parse::<u8>().ok().filter(|bits| *bits <= 32);
        match (ip.parse(), bits) {
            (Ok(ip), Some(bits)) => Ok(Self::of(ip, bits)),
            _ => Err(format!(
                "{text:?} isn't a subnet such as 192.168.1.0/24 or an address"
            )),
        }
    }
}

impl TryFrom<String> for Subnet {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Subnet> for String {
    fn from(subnet: Subnet) -> Self {
        subnet.to_string()
    }
}

/// Whether a connection from `ip` is let in by `rules` on a computer on the
/// subnets `own`.
///
/// # Errors
/// Why not.
pub fn admitted(ip: Ipv4Addr, rules: &Rules, own: &[Subnet]) -> Result<(), Why> {
    let within = |list: &[Subnet]| list.iter().any(|s| s.contains(ip));
    if ip.is_loopback() {
        Ok(())
    } else if within(&rules.block) {
        Err(Why::Blocked)
    } else if within(&rules.allow)
        || rules.servers.iter().any(|s| v4(*s) == Some(ip))
        || within(own)
        || (!rules.only_local && private(ip))
    {
        Ok(())
    } else {
        Err(Why::NotLocal)
    }
}

/// Where this computer is. Loopback, single addresses and public subnets
/// (a neighbour there is a stranger) are no subnets of its own.
fn own() -> Own {
    let listed = if_addrs::get_if_addrs().unwrap_or_else(|e| {
        warn!("can't list this computer's networks: {e}");
        Vec::new()
    });
    let mut own = Own::default();
    for interface in listed {
        let if_addrs::IfAddr::V4(at) = interface.addr else {
            continue;
        };
        own.addresses.push(at.ip);
        let bits = u32::from(at.netmask).leading_ones();
        let subnet = Subnet::of(at.ip, u8::try_from(bits).unwrap_or(32));
        // A mask of 0 would be everyone.
        let whole = private(at.ip) && (1..32).contains(&subnet.bits);
        if whole && !own.subnets.contains(&subnet) {
            own.subnets.push(subnet);
        }
    }
    own
}

impl Gate {
    /// Whether a connection from `ip` is let in by `rules`; a refusal is
    /// kept for [`Gate::refused`].
    #[must_use]
    pub fn admits(&self, ip: IpAddr, door: Door, rules: &Rules) -> bool {
        let Some(ip) = v4(ip) else {
            return ip.is_loopback();
        };
        let said = self.admitted(ip, rules);
        if let Err(why) = said {
            self.inner().note(ip, door, why, Instant::now());
        }
        said.is_ok()
    }

    /// Whether a connection from `ip` is let in by `rules`. This computer's
    /// own addresses always are. A refusal isn't kept.
    ///
    /// # Errors
    /// Why not.
    pub fn admitted(&self, ip: Ipv4Addr, rules: &Rules) -> Result<(), Why> {
        let now = Instant::now();
        let by = |own: Own| {
            if own.addresses.contains(&ip) {
                Ok(())
            } else {
                admitted(ip, rules, &own.subnets)
            }
        };
        match by(self.own(now, OWN_VALID)) {
            Ok(()) => Ok(()),
            // The network may just have changed.
            Err(_) => by(self.own(now, LOOK_AGAIN)),
        }
    }

    /// Whether `ip` may say who it is before it's refused: another server of
    /// the cluster may have a new address, on another subnet.
    #[must_use]
    pub fn may_be_server(&self, ip: IpAddr, rules: &Rules) -> bool {
        v4(ip).is_some_and(|ip| {
            !rules.servers.is_empty()
                && private(ip)
                && self.admitted(ip, rules) != Err(Why::Blocked)
        })
    }

    /// Where this computer is, looked at no longer than `valid` ago.
    fn own(&self, now: Instant, valid: Duration) -> Own {
        let mut inner = self.inner();
        let old = |at: Instant| now.saturating_duration_since(at) >= valid;
        if inner.looked.is_none_or(old) {
            inner.own = own();
            inner.looked = Some(now);
        }
        inner.own.clone()
    }

    /// The subnets this computer is on.
    #[must_use]
    pub fn local(&self) -> Vec<Subnet> {
        self.own(Instant::now(), OWN_VALID).subnets
    }

    /// Whom it refused that `rules` refuse still, newest first.
    #[must_use]
    pub fn refused(&self, rules: &Rules) -> Vec<Refused> {
        let own = self.local();
        let inner = self.inner();
        let still = |r: &&Refused| admitted(r.ip, rules, &own).is_err();
        let refused = inner.refused.iter().rev().filter(still);
        refused.take(MOST_REFUSED).cloned().collect()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Inner {
    fn note(&mut self, ip: Ipv4Addr, door: Door, why: Why, now: Instant) {
        let before = self.refused.iter().position(|r| r.ip == ip);
        let times = before
            .and_then(|at| self.refused.remove(at))
            .map_or(0, |r| r.times);
        if times == 0 {
            let reason = match why {
                Why::Blocked => "its subnet is blocked",
                Why::NotLocal => "it isn't on this computer's subnets",
            };
            warn!("network: refused a connection from {ip}: {reason} (Network, Who may connect)");
        }
        self.refused.push_back(Refused {
            ip,
            door,
            why,
            times: times.saturating_add(1),
            at: now,
        });
        if self.refused.len() > REMEMBERED {
            self.refused.pop_front();
        }
    }
}

fn v4(ip: IpAddr) -> Option<Ipv4Addr> {
    match ip {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(ip) => ip.to_ipv4_mapped(),
    }
}

/// Private, link-local or shared (100.64/10) addresses.
fn private(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || SHARED.contains(ip)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn subnets(list: &[&str]) -> Vec<Subnet> {
        list.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[test]
    fn a_server_with_a_new_address_is_heard_but_nobody_blocked_or_outside() {
        let gate = Gate::default();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let mut rules = Rules {
            only_local: true,
            block: subnets(&["10.9.9.0/24"]),
            ..Rules::default()
        };
        assert!(!gate.may_be_server(ip("10.8.8.1"), &rules), "no cluster");
        rules.servers = vec![ip("10.7.7.1")];
        assert!(gate.may_be_server(ip("10.8.8.1"), &rules));
        assert!(!gate.may_be_server(ip("10.9.9.1"), &rules), "blocked");
        assert!(!gate.may_be_server(ip("8.8.8.8"), &rules), "outside");
        assert!(gate.refused(&rules).is_empty(), "asking isn't refusing");
    }

    #[test]
    fn a_refused_address_is_remembered_past_those_shown() {
        let gate = Gate::default();
        let rules = Rules {
            only_local: true,
            ..Rules::default()
        };
        for _ in 0..2 {
            for n in 1..=40 {
                let ip = IpAddr::from([203, 0, 113, n]);
                assert!(!gate.admits(ip, Door::Link, &rules));
            }
        }
        let refused = gate.refused(&rules);
        assert_eq!(refused.len(), MOST_REFUSED);
        assert!(refused.iter().all(|r| r.times == 2));
    }

    #[test]
    fn subnets_are_read_as_people_type_them() {
        for (text, is) in [
            ("192.168.1.0/24", "192.168.1.0/24"),
            (" 192.168.1.20/24 ", "192.168.1.0/24"),
            ("10.0.0.7", "10.0.0.7/32"),
            ("0.0.0.0/0", "0.0.0.0/0"),
        ] {
            assert_eq!(text.parse::<Subnet>().unwrap().to_string(), is);
        }
        for bad in ["", "192.168.1", "192.168.1.0/33", "fe80::/10", "a/24"] {
            assert!(bad.parse::<Subnet>().is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<Subnet>("\"10.0.0.0/40\"").is_err());
        let vpn = Subnet::around("100.101.102.103".parse().unwrap());
        assert_eq!(vpn.to_string(), "100.64.0.0/10");
    }

    #[test]
    fn only_local_subnets_unless_a_list_says_otherwise() {
        let own = subnets(&["192.168.1.0/24"]);
        let said = |ip: &str, rules: &Rules| admitted(ip.parse().unwrap(), rules, &own);
        let mut rules = Rules {
            only_local: true,
            ..Rules::default()
        };
        assert_eq!(said("192.168.1.9", &rules), Ok(()));
        assert_eq!(said("127.0.0.1", &rules), Ok(()));
        for far in ["192.168.2.9", "100.100.1.1", "8.8.8.8"] {
            assert_eq!(said(far, &rules), Err(Why::NotLocal), "{far}");
        }
        rules.servers = vec!["192.168.2.9".parse().unwrap()];
        rules.allow = subnets(&["100.64.0.0/10"]);
        assert_eq!(said("192.168.2.9", &rules), Ok(()), "of the cluster");
        assert_eq!(said("100.100.1.1", &rules), Ok(()));
        // Blocking wins over every other rule but this computer itself.
        rules.block = subnets(&["192.168.0.0/16", "100.100.0.0/16", "127.0.0.0/8"]);
        for blocked in ["192.168.1.9", "192.168.2.9", "100.100.1.1"] {
            assert_eq!(said(blocked, &rules), Err(Why::Blocked), "{blocked}");
        }
        assert_eq!(said("127.0.0.1", &rules), Ok(()));
        // Any private network, as it was before this setting.
        let any = Rules::default();
        for ip in ["10.1.2.3", "172.16.0.1", "169.254.1.1", "100.64.0.1"] {
            assert_eq!(said(ip, &any), Ok(()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "100.128.0.1"] {
            assert_eq!(said(ip, &any), Err(Why::NotLocal), "{ip}");
        }
    }

    #[test]
    fn refusals_are_counted_and_go_once_let_in() {
        let gate = Gate::default();
        let mut rules = Rules {
            only_local: true,
            ..Rules::default()
        };
        let far: IpAddr = "203.0.113.9".parse().unwrap();
        assert!(!gate.admits(far, Door::Window, &rules));
        assert!(!gate.admits(far, Door::Link, &rules));
        assert!(!gate.admits("2001:db8::1".parse().unwrap(), Door::Link, &rules));
        let refused = gate.refused(&rules);
        assert_eq!(refused.len(), 1);
        assert_eq!((refused[0].times, refused[0].door), (2, Door::Link));
        rules.allow = subnets(&["203.0.113.0/24"]);
        assert!(gate.admits("::ffff:203.0.113.9".parse().unwrap(), Door::Link, &rules));
        assert!(gate.refused(&rules).is_empty());
    }
}
