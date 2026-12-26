//! When this PC's own Wi-Fi last finished looking for networks, so a
//! stutter in the input from a Wi-Fi node can be told apart from other
//! causes (docs/wifi-latency.md).
//!
//! A PC on Wi-Fi that scans leaves its channel for 95 to 155 ms several
//! times a second; everything a node sent meanwhile arrives in a clump.
//! NetworkManager keeps when each Wi-Fi device's last scan ended
//! (`LastScan`, milliseconds on the boot-time clock, -1 for never). Only
//! Linux with NetworkManager is asked, through `busctl` (no library, no
//! root); anywhere else, or when `busctl` or NetworkManager is missing, the
//! answer is [`ScanReading::Unavailable`], without any log line.
//!
//! The question is asked from a thread of its own, never from a node's
//! (`crate::stall`).

// =============================================================================
// Imports
// =============================================================================

use std::path::Path;
use std::time::Duration;

// =============================================================================
// Constants
// =============================================================================

/// How long `busctl` has to answer before it is given up on.
pub const BUSCTL_TIMEOUT: Duration = Duration::from_secs(3);

/// NetworkManager's bus name and its main object.
const NM_NAME: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";

/// NetworkManager's wireless device interface, which has `LastScan`.
const NM_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";

/// The longest interface name Linux allows (`IFNAMSIZ` minus the NUL).
const IFACE_MAX: usize = 15;

// =============================================================================
// Types
// =============================================================================

/// What the PC's Wi-Fi said about its last scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanReading {
    /// Can't tell: not Linux, no `busctl`, no NetworkManager, no Wi-Fi, or
    /// no answer in time.
    Unavailable,
    /// There is Wi-Fi, and it has never scanned.
    NeverScanned,
    /// The newest scan of any Wi-Fi interface ended this long ago.
    EndedAgo(Duration),
}

/// Where the last scan time comes from. A trait so tests use a fake.
pub trait ScanSource: Send + Sync {
    /// Asks, once; may take up to a few seconds, so never call it from a
    /// node's thread.
    fn last_scan(&self) -> ScanReading;
}

/// This PC's NetworkManager on Linux; always [`ScanReading::Unavailable`]
/// elsewhere.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemScans;

// =============================================================================
// Public API
// =============================================================================

impl ScanSource for SystemScans {
    #[cfg(target_os = "linux")]
    fn last_scan(&self) -> ScanReading {
        let interfaces = wifi_interfaces(Path::new("/sys/class/net"));
        let Some(uptime_ms) = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|text| parse_uptime_ms(&text))
        else {
            return ScanReading::Unavailable;
        };
        last_scan_via(&run_busctl, &interfaces, uptime_ms)
    }

    #[cfg(not(target_os = "linux"))]
    fn last_scan(&self) -> ScanReading {
        ScanReading::Unavailable
    }
}

/// The Wi-Fi interfaces under `net_dir` (`/sys/class/net`): those with a
/// `wireless` or `phy80211` entry. Names that aren't plain interface names
/// are left out, so nothing odd reaches a command line.
#[must_use]
pub fn wifi_interfaces(net_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(net_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let dir = entry.path();
            let wireless = dir.join("wireless").exists() || dir.join("phy80211").exists();
            (wireless && is_plain_interface_name(&name)).then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// Whether `name` is a plausible interface name: 1 to 15 letters, digits,
/// `-`, `_` or `.`, not starting with `-` (which `busctl` would read as an
/// option).
#[must_use]
pub fn is_plain_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= IFACE_MAX
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The object path in `busctl call ... GetDeviceByIpIface`'s reply
/// (`o "/org/freedesktop/NetworkManager/Devices/2"`), if it is one.
#[must_use]
pub fn parse_object_path(reply: &str) -> Option<String> {
    let rest = reply.trim().strip_prefix("o ")?.trim();
    let path = rest.strip_prefix('"')?.strip_suffix('"')?;
    let ok = path.starts_with(NM_PATH)
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_'));
    ok.then(|| path.to_owned())
}

/// The number in `busctl get-property`'s reply for an `x` property
/// (`x 26213942`).
#[must_use]
pub fn parse_int64(reply: &str) -> Option<i64> {
    reply.trim().strip_prefix("x ")?.trim().parse().ok()
}

/// Milliseconds since boot from `/proc/uptime`'s text (`12345.67 98765.43`);
/// that file counts the same boot-time clock as `LastScan`.
#[must_use]
pub fn parse_uptime_ms(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    let (secs, frac) = first.split_once('.').unwrap_or((first, ""));
    let secs: u64 = secs.parse().ok()?;
    let mut millis = frac.bytes().take(3).map(|b| b.checked_sub(b'0'));
    let mut fraction = 0_u64;
    for _ in 0..3 {
        let digit = match millis.next() {
            Some(Some(d)) if d < 10 => u64::from(d),
            Some(_) => return None,
            None => 0,
        };
        fraction = fraction * 10 + digit;
    }
    secs.checked_mul(1000)?.checked_add(fraction)
}

/// How long ago a scan ended, from `LastScan` and the boot-time clock now
/// (both milliseconds): -1 is never.
#[must_use]
pub fn reading_from(last_scan_ms: i64, uptime_ms: u64) -> ScanReading {
    let Ok(ended) = u64::try_from(last_scan_ms) else {
        return ScanReading::NeverScanned;
    };
    ScanReading::EndedAgo(Duration::from_millis(uptime_ms.saturating_sub(ended)))
}

/// Asks NetworkManager about each of `interfaces` with `run` (the `busctl`
/// arguments in, its output out, `None` for any failure) and returns the
/// newest scan. Any interface that can't be read is passed over; none that
/// can is [`ScanReading::Unavailable`].
pub fn last_scan_via(
    run: &dyn Fn(&[&str]) -> Option<String>,
    interfaces: &[String],
    uptime_ms: u64,
) -> ScanReading {
    let mut best: Option<ScanReading> = None;
    for name in interfaces {
        let Some(reading) = interface_scan(run, name, uptime_ms) else {
            continue;
        };
        best = Some(match (best, reading) {
            (Some(ScanReading::EndedAgo(a)), ScanReading::EndedAgo(b)) => {
                ScanReading::EndedAgo(a.min(b))
            }
            (Some(e @ ScanReading::EndedAgo(_)), _) => e,
            _ => reading,
        });
    }
    best.unwrap_or(ScanReading::Unavailable)
}

// =============================================================================
// Helpers
// =============================================================================

fn interface_scan(
    run: &dyn Fn(&[&str]) -> Option<String>,
    name: &str,
    uptime_ms: u64,
) -> Option<ScanReading> {
    if !is_plain_interface_name(name) {
        return None;
    }
    let reply = run(&[
        "--system",
        "--no-pager",
        "call",
        NM_NAME,
        NM_PATH,
        NM_NAME,
        "GetDeviceByIpIface",
        "s",
        name,
    ])?;
    let device = parse_object_path(&reply)?;
    let reply = run(&[
        "--system",
        "--no-pager",
        "get-property",
        NM_NAME,
        &device,
        NM_WIRELESS,
        "LastScan",
    ])?;
    Some(reading_from(parse_int64(&reply)?, uptime_ms))
}

/// Runs `busctl` with `args`, giving up after [`BUSCTL_TIMEOUT`]. `None`
/// for any failure (missing program, error status, timeout), silently:
/// most PCs have no NetworkManager.
#[cfg(target_os = "linux")]
fn run_busctl(args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let mut child = Command::new(crate::attach_driver::linux_tool("busctl"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + BUSCTL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut text = String::new();
    child
        .stdout
        .take()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_busctl_prints() {
        assert_eq!(
            parse_object_path("o \"/org/freedesktop/NetworkManager/Devices/2\"\n"),
            Some("/org/freedesktop/NetworkManager/Devices/2".to_owned())
        );
        assert_eq!(parse_int64("x 26213942\n"), Some(26_213_942));
        assert_eq!(parse_int64("x -1"), Some(-1));
        for bad in ["", "s \"x\"", "x", "x abc", "x 1 2"] {
            assert_eq!(parse_int64(bad), None, "{bad:?}");
        }
        for bad in [
            "",
            "o \"\"",
            "o /org/freedesktop/NetworkManager/Devices/2",
            "o \"/etc/passwd\"",
            "o \"/org/freedesktop/NetworkManager/Devices/2; rm\"",
        ] {
            assert_eq!(parse_object_path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn uptime_is_read_to_the_millisecond() {
        assert_eq!(parse_uptime_ms("26214.97 98765.43\n"), Some(26_214_970));
        assert_eq!(parse_uptime_ms("12.5 1.0"), Some(12_500));
        assert_eq!(parse_uptime_ms("7 1.0"), Some(7_000));
        assert_eq!(parse_uptime_ms("12.3456 1.0"), Some(12_345));
        assert_eq!(parse_uptime_ms(""), None);
        assert_eq!(parse_uptime_ms("up 1.0"), None);
    }

    #[test]
    fn last_scan_minus_one_is_never() {
        assert_eq!(reading_from(-1, 30_000), ScanReading::NeverScanned);
        assert_eq!(
            reading_from(26_213_942, 26_214_970),
            ScanReading::EndedAgo(Duration::from_millis(1028))
        );
        // A scan "after" now (clock rounding) is not in the future.
        assert_eq!(
            reading_from(5000, 4990),
            ScanReading::EndedAgo(Duration::ZERO)
        );
    }

    #[test]
    fn interface_names_are_checked() {
        for good in ["wlan0", "wlp3s0", "wl-1", "w_1.2"] {
            assert!(is_plain_interface_name(good), "{good}");
        }
        for bad in ["", "-h", "a b", "a/b", "abcdefghijklmnop", "w;x"] {
            assert!(!is_plain_interface_name(bad), "{bad}");
        }
    }

    fn fake_nm(
        scans: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&[&str]) -> Option<String> {
        move |args: &[&str]| {
            if args.contains(&"GetDeviceByIpIface") {
                let name = args.last()?;
                scans
                    .iter()
                    .position(|(n, _)| n == name)
                    .map(|i| format!("o \"/org/freedesktop/NetworkManager/Devices/{}\"\n", i + 2))
            } else {
                let index: usize = args
                    .iter()
                    .find_map(|a| a.strip_prefix("/org/freedesktop/NetworkManager/Devices/"))?
                    .parse()
                    .ok()?;
                Some(format!("x {}\n", scans.get(index - 2)?.1))
            }
        }
    }

    #[test]
    fn the_newest_scan_of_any_interface_wins() {
        let run = fake_nm(&[("wlan0", "26213942"), ("wlan1", "26200000")]);
        let both = ["wlan0".to_owned(), "wlan1".to_owned()];
        assert_eq!(
            last_scan_via(&run, &both, 26_214_970),
            ScanReading::EndedAgo(Duration::from_millis(1028))
        );
        let never = fake_nm(&[("wlan0", "-1")]);
        assert_eq!(
            last_scan_via(&never, &["wlan0".to_owned()], 5000),
            ScanReading::NeverScanned
        );
        // A scanned interface beats one that never has.
        let mixed = fake_nm(&[("wlan0", "-1"), ("wlan1", "4000")]);
        let both = ["wlan0".to_owned(), "wlan1".to_owned()];
        assert_eq!(
            last_scan_via(&mixed, &both, 5000),
            ScanReading::EndedAgo(Duration::from_millis(1000))
        );
    }

    #[test]
    fn no_network_manager_or_no_wifi_is_unavailable() {
        let none = |_: &[&str]| None;
        assert_eq!(
            last_scan_via(&none, &["wlan0".to_owned()], 5000),
            ScanReading::Unavailable
        );
        assert_eq!(last_scan_via(&none, &[], 5000), ScanReading::Unavailable);
        // NetworkManager doesn't know the interface.
        let run = fake_nm(&[("wlan0", "1000")]);
        assert_eq!(
            last_scan_via(&run, &["wlan9".to_owned()], 5000),
            ScanReading::Unavailable
        );
    }

    #[test]
    fn wifi_interfaces_are_found_by_their_sysfs_entries() {
        let root = std::env::temp_dir().join(format!("bt-wifi-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["wlan0/wireless", "wlp2/phy80211", "eth0", "lo"] {
            assert!(std::fs::create_dir_all(root.join(dir)).is_ok());
        }
        assert_eq!(wifi_interfaces(&root), ["wlan0", "wlp2"]);
        assert!(wifi_interfaces(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
