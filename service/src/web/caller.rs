//! Whose program is at the other end of a connection to the window on
//! `127.0.0.1` (docs/gui-plan.md §1): a local administrator of this PC has
//! full control of Blueteeth, everyone else a limited window
//! ([`super::lan::Role::Limited`]). The operating system says who it is, so
//! there is no secret an administrator's page has to hold, and nothing in
//! what a request says can change it.
//!
//! - Windows: the account of the program that made the connection, and
//!   whether it is in the local Administrators group, elevated or not
//!   ([`blueteeth_platform::peer`]). Not Windows' own account (LocalSystem):
//!   a service that passes on what others send runs as that.
//! - Linux: the connection's user (`/proc/net/tcp`), and whether it is in a
//!   group whose members administer the computer ([`ADMIN_GROUPS`]), as the
//!   system knows them (`getent`, `id`: accounts from a directory too). Not
//!   root, for the same reason as LocalSystem; root reads the
//!   administrators' token instead ([`super::token::admin_path`]).
//! - Where the service runs as a person's own program rather than as the
//!   system's service, that person has full control.
//!
//! Who can't be told is limited. Membership is looked at again every
//! [`KEEP`], also while an event stream runs.

// =============================================================================
// Imports
// =============================================================================

use std::cell::Cell;
use std::io;
use std::net::{SocketAddr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use log::{debug, warn};

// =============================================================================
// Constants
// =============================================================================

/// How long what was found out holds.
pub const KEEP: Duration = Duration::from_secs(60);

/// The groups whose members administer a Linux computer: Debian and Ubuntu
/// (`sudo`, once `admin`), Fedora and others (`wheel`). polkit asks for the
/// password of one of these too.
#[cfg_attr(windows, allow(dead_code))]
const ADMIN_GROUPS: [&str; 3] = ["sudo", "wheel", "admin"];

// =============================================================================
// Types
// =============================================================================

/// The program at the other end of one connection.
pub struct Caller {
    /// Its end and this one; `None` if they can't be read.
    ends: Option<(SocketAddrV4, SocketAddrV4)>,
    known: Cell<Option<(Instant, bool)>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Caller {
    /// Whoever made the connection `stream`.
    #[must_use]
    pub fn of(stream: &TcpStream) -> Self {
        let v4 = |a: io::Result<SocketAddr>| match a {
            Ok(SocketAddr::V4(a)) if a.ip().is_loopback() => Some(a),
            _ => None,
        };
        Self {
            ends: v4(stream.peer_addr()).zip(v4(stream.local_addr())),
            known: Cell::new(None),
        }
    }

    /// Whether it is a program of an administrator of this PC's. `false` if
    /// that can't be told; one that was an administrator's stays so then.
    #[must_use]
    pub fn administrator(&self) -> bool {
        static WARNED: AtomicBool = AtomicBool::new(false);
        let before = self.known.get();
        if let Some((at, administrator)) = before {
            if at.elapsed() < KEEP {
                return administrator;
            }
        }
        let found = self
            .ends
            .ok_or_else(|| io::Error::other("not a connection on this PC"))
            .and_then(|(peer, own)| administers(peer, own));
        let administrator = found.unwrap_or_else(|e| {
            let text = "window: can't tell which account a program of this PC's runs as";
            if WARNED.swap(true, Ordering::Relaxed) {
                debug!("{text}: {e}");
            } else {
                warn!("{text} ({e}): its window is limited");
            }
            before.is_some_and(|(_, was)| was)
        });
        self.known.set(Some((Instant::now(), administrator)));
        administrator
    }

    /// The SID of its account; `None` where there are none, or if it can't
    /// be told or is Windows' own.
    #[must_use]
    pub fn sid(&self) -> Option<String> {
        #[cfg(windows)]
        {
            let (peer, own) = self.ends?;
            let account = blueteeth_platform::peer::account(peer, own).ok()?;
            (!account.system).then_some(account.sid)
        }
        #[cfg(not(windows))]
        None
    }
}

// =============================================================================
// Windows
// =============================================================================

#[cfg(windows)]
fn administers(peer: SocketAddrV4, own: SocketAddrV4) -> io::Result<bool> {
    let account = blueteeth_platform::peer::account(peer, own)?;
    let as_person = !crate::winservice::as_service() && account.own;
    Ok(as_person || (account.administrator && !account.system))
}

// =============================================================================
// Linux
// =============================================================================

#[cfg(not(windows))]
fn administers(peer: SocketAddrV4, own: SocketAddrV4) -> io::Result<bool> {
    let tables = ["/proc/net/tcp", "/proc/net/tcp6"];
    let uid = tables
        .iter()
        .filter_map(|table| std::fs::read_to_string(table).ok())
        .find_map(|table| uid_of(&table, peer, own))
        .ok_or_else(|| io::Error::other("the connection isn't in the list"))?;
    if !super::token::is_shared() && own_uid() == Some(uid) {
        return Ok(true);
    }
    if uid == 0 {
        return Ok(false);
    }
    in_admin_group(uid)
}

/// The user this program runs as.
#[cfg(not(windows))]
fn own_uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Whether user `uid` is in one of [`ADMIN_GROUPS`]; asked once per
/// [`KEEP`], as every request on a new connection wants it.
#[cfg(not(windows))]
fn in_admin_group(uid: u32) -> io::Result<bool> {
    use std::collections::HashMap;
    use std::sync::{Mutex, PoisonError};
    static KNOWN: Mutex<Option<HashMap<u32, (Instant, bool)>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let known = known.get_or_insert_with(HashMap::new);
    known.retain(|_, (at, _)| at.elapsed() < KEEP);
    if let Some((_, administrator)) = known.get(&uid) {
        return Ok(*administrator);
    }
    let entry = said("/usr/bin/getent", &["passwd", &uid.to_string()])?;
    let name = entry
        .split(':')
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| io::Error::other("the user has no name"))?;
    let groups = said("/usr/bin/id", &["-nG", "--", name])?;
    let administrator = names_admin_group(&groups);
    known.insert(uid, (Instant::now(), administrator));
    Ok(administrator)
}

/// What a program of the system's says.
#[cfg(not(windows))]
fn said(program: &str, arguments: &[&str]) -> io::Result<String> {
    let output = std::process::Command::new(program)
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("{program}: {}", output.status)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether `id -nG`'s answer has one of [`ADMIN_GROUPS`].
#[cfg_attr(windows, allow(dead_code))]
fn names_admin_group(groups: &str) -> bool {
    groups.split_whitespace().any(|g| ADMIN_GROUPS.contains(&g))
}

/// The user whose open connection from `peer` to `own` is in `table`
/// (`/proc/net/tcp` or `tcp6`).
#[cfg_attr(windows, allow(dead_code))]
fn uid_of(table: &str, peer: SocketAddrV4, own: SocketAddrV4) -> Option<u32> {
    /// `ESTABLISHED`: one that is closing no longer says whose it was.
    const OPEN: &str = "01";
    // The kernel prints an address as the number its bytes are in memory.
    let address = |a: SocketAddrV4| {
        let ip = u32::from_ne_bytes(a.ip().octets());
        format!("{ip:08X}:{:04X}", a.port())
    };
    let mapped = |a: &str| {
        let prefix = u32::from_ne_bytes([0, 0, 0xFF, 0xFF]);
        format!("0000000000000000{prefix:08X}{a}")
    };
    let is = |field: &str, wanted: &str| field == wanted || field == mapped(wanted);
    let (peer, own) = (address(peer), address(own));
    table.lines().find_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let (local, remote, state) = (fields.next()?, fields.next()?, fields.next()?);
        if !is(local, &peer) || !is(remote, &own) || state != OPEN {
            return None;
        }
        // Queues, timer and retransmissions come before it.
        fields.nth(3)?.parse().ok()
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn the_service_run_by_hand_is_its_own_users() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        assert!(Caller::of(&server).administrator());
        drop(client);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn a_connections_user_is_read_from_the_kernels_list() {
        let own = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47_800);
        let peer = |port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        // The service's own end of the same connection comes first.
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:BAB8 0100007F:C001 01 00000000:00000000 00:00000000 00000000   990        0 1 1 0\n\
   1: 0100007F:C001 0100007F:BAB8 01 00000000:00000000 00:00000000 00000000  1000        0 2 1 0\n\
   2: 0100007F:C002 0100007F:BAB8 06 00000000:00000000 03:00000000 00000000     0        0 0 3 0\n";
        assert_eq!(uid_of(table, peer(0xC001), own), Some(1000));
        assert_eq!(uid_of(table, peer(0xC002), own), None, "closed");
        assert_eq!(uid_of(table, peer(0xC003), own), None);
        let six =
            "   0: 0000000000000000FFFF00000100007F:C001 0000000000000000FFFF00000100007F:BAB8 01 \
                   00000000:00000000 00:00000000 00000000  1001        0 2 1 0\n";
        assert_eq!(uid_of(six, peer(0xC001), own), Some(1001));
    }

    #[test]
    fn only_the_administrators_groups_count() {
        assert!(names_admin_group("ana adm sudo\n"));
        assert!(names_admin_group("ana wheel"));
        assert!(!names_admin_group("ana sudoers users wheels"));
    }
}
