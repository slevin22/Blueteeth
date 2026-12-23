//! Holding off this PC's Wi-Fi scans while someone plays
//! (`network.quiet_wifi`, docs/wifi-quiet.md).
//!
//! A PC on Wi-Fi looks for a better access point by itself now and then. Its
//! radio leaves the network's channel about a tenth of a second at a time, for
//! around ten seconds, and what is sent to it waits: input over a network
//! stutters. While the option is on and a device plays here over the network,
//! this asks the system to leave that out:
//!
//! - **Linux** (NetworkManager with wpa_supplicant): the root unit
//!   `blueteeth-wifi-quiet@<interface>.service` turns wpa_supplicant's
//!   background scan off and puts it back when it stops. Started and stopped
//!   as the attach unit is ([`crate::linux_attach`]). The connection stays up.
//! - **Windows**: media streaming mode ([`blueteeth_platform`]), as Moonlight
//!   asks for.
//!
//! A scan a person or a program asks for (opening the desktop's list of
//! networks) still runs.

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};

use crate::web::Shared;

// =============================================================================
// Constants
// =============================================================================

/// How often it looks whether someone plays.
const CHECK: Duration = Duration::from_secs(2);
/// Someone plays if a device sent input this recently.
const PLAYING: Duration = Duration::from_secs(120);
/// How often it looks whether what it asked for still holds, and tries again
/// after a failure.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

// =============================================================================
// Types
// =============================================================================

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    /// The option is off.
    #[default]
    Off,
    /// On, and nobody plays over the network now.
    Waiting,
    /// Scans are held off.
    Holding,
    /// This PC isn't on Wi-Fi, so nothing needs doing.
    NoWifi,
    /// The system refused; why.
    Failed(String),
}

/// What a system did when asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// Scans are held off.
    Yes,
    /// This PC isn't on Wi-Fi.
    NoWifi,
}

/// How a system holds scans off.
trait System {
    /// Holds them off, or sees that they still are. Asked again every
    /// [`LOOK_AGAIN`].
    fn hold(&mut self) -> Result<Held, String>;
    /// Lets the system scan as before.
    fn release(&mut self);
}

/// Decides when to ask the system.
struct Keeper<S> {
    system: S,
    status: Status,
    /// When the system was last asked, while someone plays.
    asked: Option<Instant>,
}

// =============================================================================
// Public API
// =============================================================================

impl Status {
    /// `{"state", "error"}` for the window.
    #[must_use]
    pub fn json(&self) -> Value {
        let (state, error) = match self {
            Self::Off => ("off", None),
            Self::Waiting => ("waiting", None),
            Self::Holding => ("holding", None),
            Self::NoWifi => ("no_wifi", None),
            Self::Failed(why) => ("failed", Some(why)),
        };
        json!({ "state": state, "error": error })
    }
}

/// Starts the thread that follows `network.quiet_wifi` and who plays.
///
/// # Errors
/// If the thread can't be started.
pub fn supervise(shared: Arc<Shared>) -> io::Result<()> {
    thread::Builder::new()
        .name("wifi quiet".into())
        .spawn(move || {
            let mut keeper = Keeper::new(system::new());
            // Left from a run that was killed.
            keeper.system.release();
            loop {
                let now = Instant::now();
                let on = shared.config().settings.network.quiet_wifi;
                let playing = on && shared.model().network_input_since(now, PLAYING);
                if keeper.look(on, playing, now) {
                    shared.set_wifi_quiet(keeper.status.clone());
                }
                thread::sleep(CHECK);
            }
        })?;
    Ok(())
}

// =============================================================================
// Helpers
// =============================================================================

impl<S: System> Keeper<S> {
    fn new(system: S) -> Self {
        Self {
            system,
            status: Status::Off,
            asked: None,
        }
    }

    /// One look: asks the system what is due. Whether the status changed.
    fn look(&mut self, on: bool, playing: bool, now: Instant) -> bool {
        let next = if on && playing {
            let due = self
                .asked
                .is_none_or(|at| now.saturating_duration_since(at) >= LOOK_AGAIN);
            if !due {
                return false;
            }
            self.asked = Some(now);
            match self.system.hold() {
                Ok(Held::Yes) => Status::Holding,
                Ok(Held::NoWifi) => Status::NoWifi,
                Err(why) => Status::Failed(why),
            }
        } else {
            if self.asked.take().is_some() {
                self.system.release();
            }
            if on {
                Status::Waiting
            } else {
                Status::Off
            }
        };
        if next == self.status {
            return false;
        }
        match &next {
            Status::Holding => info!("Wi-Fi: this PC's own scans are held off while someone plays"),
            Status::Failed(why) => warn!("Wi-Fi: can't hold off this PC's scans: {why}"),
            _ if self.status == Status::Holding => info!("Wi-Fi: this PC scans by itself again"),
            _ => {}
        }
        self.status = next;
        true
    }
}

/// Linux: one unit per Wi-Fi interface that is up.
#[cfg(not(windows))]
mod system {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use log::debug;

    use super::{Held, System};
    use crate::linux_attach::systemctl;

    /// The unit's name up to the interface
    /// (`packaging/linux/blueteeth-wifi-quiet@.service`).
    pub(super) const UNIT_PREFIX: &str = "blueteeth-wifi-quiet@";
    const INTERFACES: &str = "/sys/class/net";
    /// Linux's longest interface name.
    const NAME_MAX: usize = 15;

    pub(super) fn new() -> Units {
        Units::default()
    }

    #[derive(Default)]
    pub(super) struct Units {
        /// The interfaces whose unit was started.
        started: BTreeSet<String>,
    }

    /// The unit for `interface`; `None` for a name the polkit rule and the
    /// helper wouldn't take.
    pub(super) fn unit_for(interface: &str) -> Option<String> {
        let mut bytes = interface.bytes();
        let ok = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
            && interface.len() <= NAME_MAX;
        ok.then(|| format!("{UNIT_PREFIX}{interface}.service"))
    }

    /// The Wi-Fi interfaces under `root` that are connected.
    pub(super) fn wifi_up(root: &Path) -> BTreeSet<String> {
        fs::read_dir(root)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let up = fs::read_to_string(path.join("operstate")).ok()?;
                (path.join("phy80211").exists() && up.trim() == "up")
                    .then(|| path.file_name()?.to_str().map(str::to_owned))?
            })
            .collect()
    }

    impl System for Units {
        fn hold(&mut self) -> Result<Held, String> {
            let now = wifi_up(Path::new(INTERFACES));
            for gone in self.started.difference(&now).cloned().collect::<Vec<_>>() {
                if let Some(unit) = unit_for(&gone) {
                    let _ = systemctl("stop", &unit);
                }
                self.started.remove(&gone);
            }
            if now.is_empty() {
                return Ok(Held::NoWifi);
            }
            for interface in now {
                let unit = unit_for(&interface)
                    .ok_or_else(|| format!("{interface:?} isn't a name it can use"))?;
                if self.started.contains(&interface) && systemctl("is-active", &unit).is_ok() {
                    continue;
                }
                systemctl("start", &unit)?;
                self.started.insert(interface);
                // It ends at once if it can't work here.
                std::thread::sleep(std::time::Duration::from_secs(1));
                systemctl("is-active", &unit).map_err(|_| {
                    "it needs NetworkManager with wpa_supplicant (see the system log for blueteeth-wifi-quiet)"
                        .to_owned()
                })?;
            }
            Ok(Held::Yes)
        }

        fn release(&mut self) {
            // Those from an earlier run too.
            let mut names = std::mem::take(&mut self.started);
            names.extend(wifi_up(Path::new(INTERFACES)));
            for unit in names.iter().filter_map(|name| unit_for(name)) {
                if let Err(e) = systemctl("stop", &unit) {
                    debug!("Wi-Fi: {e}");
                }
            }
        }
    }
}

/// Windows: media streaming mode, for as long as its handle is kept.
#[cfg(windows)]
mod system {
    use blueteeth_platform::wlan::Streaming;

    use super::{Held, System};

    pub(super) fn new() -> Wlan {
        Wlan::default()
    }

    #[derive(Default)]
    pub(super) struct Wlan(Option<Streaming>);

    impl System for Wlan {
        /// Asked for afresh each time: a reconnected interface starts without.
        fn hold(&mut self) -> Result<Held, String> {
            self.0 = Streaming::start().map_err(|e| format!("Windows error {e}"))?;
            Ok(if self.0.is_some() {
                Held::Yes
            } else {
                Held::NoWifi
            })
        }

        fn release(&mut self) {
            self.0 = None;
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        holds: usize,
        releases: usize,
        fails: bool,
    }

    impl System for Fake {
        fn hold(&mut self) -> Result<Held, String> {
            self.holds += 1;
            if self.fails {
                Err("no".into())
            } else {
                Ok(Held::Yes)
            }
        }
        fn release(&mut self) {
            self.releases += 1;
        }
    }

    #[test]
    fn scans_are_held_off_only_while_on_and_playing() {
        let mut keeper = Keeper::new(Fake::default());
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        assert!(!keeper.look(false, false, at(0)), "off already");
        assert!(keeper.look(true, false, at(2)));
        assert_eq!(keeper.status, Status::Waiting);
        assert_eq!((keeper.system.holds, keeper.system.releases), (0, 0));
        assert!(keeper.look(true, true, at(4)));
        assert_eq!(keeper.status, Status::Holding);
        assert!(!keeper.look(true, true, at(6)));
        assert_eq!(keeper.system.holds, 1, "not asked every look");
        assert!(!keeper.look(true, true, at(40)));
        assert_eq!(keeper.system.holds, 2, "looked at again");
        assert!(keeper.look(true, false, at(42)));
        assert_eq!(keeper.system.releases, 1);
        assert!(keeper.look(true, true, at(44)));
        assert!(keeper.look(false, true, at(46)), "turned off while playing");
        assert_eq!(keeper.status, Status::Off);
        assert_eq!(keeper.system.releases, 2);
        assert!(!keeper.look(false, true, at(48)));
        assert_eq!(keeper.system.releases, 2, "once");
    }

    #[test]
    fn a_refusal_is_said_and_tried_again_later() {
        let mut keeper = Keeper::new(Fake {
            fails: true,
            ..Fake::default()
        });
        let t0 = Instant::now();
        assert!(keeper.look(true, true, t0));
        assert_eq!(
            keeper.status.json(),
            json!({"state": "failed", "error": "no"})
        );
        assert!(!keeper.look(true, true, t0 + Duration::from_secs(2)));
        assert_eq!(keeper.system.holds, 1);
        keeper.system.fails = false;
        assert!(keeper.look(true, true, t0 + LOOK_AGAIN));
        assert_eq!(keeper.status, Status::Holding);
    }

    #[cfg(not(windows))]
    #[test]
    fn only_connected_wifi_interfaces_with_plain_names_get_a_unit() {
        use super::system::{unit_for, wifi_up};
        let root = std::env::temp_dir().join(format!("blueteeth-net-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (name, wifi, state) in [
            ("wlan0", true, "up\n"),
            ("wlan1", true, "down\n"),
            ("eth0", false, "up\n"),
        ] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("operstate"), state).unwrap();
            if wifi {
                std::fs::create_dir(dir.join("phy80211")).unwrap();
            }
        }
        assert_eq!(wifi_up(&root).into_iter().collect::<Vec<_>>(), ["wlan0"]);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            unit_for("wlp1s0").as_deref(),
            Some("blueteeth-wifi-quiet@wlp1s0.service")
        );
        for bad in [
            "",
            "-x",
            "wlan0;id",
            "a b",
            "wlan0/../x",
            "abcdefghijklmnop",
        ] {
            assert_eq!(unit_for(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_unit_helper_and_rule_name_the_same_unit() {
        let rule = include_str!("../../packaging/linux/50-blueteeth-wifi-quiet.rules");
        assert!(rule.contains("^blueteeth-wifi-quiet@[A-Za-z0-9][A-Za-z0-9_.-]{0,14}"));
        let helper = include_str!("../../packaging/linux/blueteeth-wifi-quiet");
        assert!(helper.contains("^[A-Za-z0-9][A-Za-z0-9_.-]{0,14}$"));
        let unit = include_str!("../../packaging/linux/blueteeth-wifi-quiet@.service");
        assert!(unit.contains("ExecStart=/usr/libexec/blueteeth/blueteeth-wifi-quiet %i\n"));
    }
}
