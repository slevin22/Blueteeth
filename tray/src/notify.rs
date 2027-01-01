//! Which notifications to show, from one poll to the next. Pure: the poll
//! thread (`main.rs`) feeds it what the service said and shows what it
//! returns (`platform::show_notification`).
//!
//! Rules (the window's "Notifications" setting, plan §5.7):
//!
//! - Only changes between two polls are shown, never how things stood when
//!   the tray started or the service came back, so there is no burst of
//!   notifications then. Two are told whenever they hold, once each: a
//!   device to charge tonight, and a newer Blueteeth.
//! - At most one notification per device (or node, or the service) a
//!   minute; more are dropped, not queued.
//! - The same text twice in one poll (the two halves of a Joy-Con pair)
//!   shows once; more than [`MAX_PER_POLL`] at once become one summary.
//! - The service counts as stopped after [`MISSES_BEFORE_STOPPED`] polls in
//!   a row without an answer, so one slow reply doesn't raise an alarm.
//! - A low battery warns once, and again only after the device's battery
//!   has risen [`BATTERY_REARM`] points above the level. If the device had
//!   another notification within the minute, the warning waits it out.
//! - A device that signs in to the window from the network (the state's
//!   `lan.sessions`, docs/lan-window.md) is shown at every level but off,
//!   so the owner notices one that wasn't theirs.
//! - A newer Blueteeth found by the service's once-a-day check (the state's
//!   `update.available`, docs/releases.md) is shown once per version, at
//!   every level but off; `main.rs` keeps which it was in a file.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::settings::Level;

// =============================================================================
// Constants
// =============================================================================

/// Path of the service's full state, read for notifications.
pub const STATE_PATH: &str = "/api/v1/state";

/// No more than one notification per device, node or the service this often.
pub const PER_SOURCE_INTERVAL: Duration = Duration::from_secs(60);

/// More notifications than this from one poll become one summary.
pub const MAX_PER_POLL: usize = 3;

/// Polls in a row without an answer before the service counts as stopped.
pub const MISSES_BEFORE_STOPPED: u32 = 2;

/// How far above the warning level a battery must rise before it can warn
/// again.
pub const BATTERY_REARM: u8 = 5;

/// The source key for notices about the service itself.
const SERVICE_KEY: &str = "service";

/// The source key for a newer Blueteeth.
const UPDATE_KEY: &str = "update";

// =============================================================================
// Types
// =============================================================================

/// One node in the service's state, as far as notifications need it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StateNode {
    /// The board's unique ID.
    pub serial: String,
    /// The name the owner gave it.
    pub name: String,
    /// Whether it is connected (USB or Wi-Fi).
    pub plugged_in: bool,
    /// Its firmware update, if the service reports one.
    #[serde(default)]
    pub update: Option<StateUpdate>,
}

/// A node's firmware update.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StateUpdate {
    /// `idle`, `sending`, …, `done` or `failed`.
    pub state: String,
    /// Why it failed, if it did.
    #[serde(default)]
    pub error: Option<String>,
}

/// One device in the service's state, as far as notifications need it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StateDevice {
    /// Bluetooth address: the device's key.
    pub address: String,
    /// The name it gives itself.
    pub name: String,
    /// The name the window shows (the owner's, or a Joy-Con pair's).
    #[serde(default)]
    pub label: Option<String>,
    /// Connected through a node now.
    pub connected: bool,
    /// The node's serial, while connected.
    #[serde(default)]
    pub node: Option<String>,
    /// Battery, percent, where known.
    #[serde(default)]
    pub battery: Option<u8>,
    /// A Joy-Con's other half, by address.
    #[serde(default)]
    pub pair_with: Option<String>,
    /// What the owner set for it.
    #[serde(default)]
    pub settings: OwnSettings,
    /// Its battery's last level, and how long that lasts.
    #[serde(default)]
    pub last_battery: Option<LastBattery>,
    /// To be charged tonight (an older service: none).
    #[serde(default)]
    pub charge: Option<Charge>,
}

/// The service's forecast of a battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct LastBattery {
    /// How long it lasts, in seconds, where known.
    #[serde(default)]
    pub left_s: Option<u32>,
}

/// A device that's usually played tomorrow and likely won't last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Charge {
    /// That day's number: said once for each.
    pub day: i64,
    /// Its weekday, Monday 0.
    pub weekday: usize,
}

/// A device's own settings, as far as notifications need them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OwnSettings {
    /// "Warn at battery", percent, instead of the one for all; 0 is never.
    #[serde(default)]
    pub battery_warning: Option<u8>,
    /// `pair` for a Joy-Con used with its other half as one controller.
    #[serde(default)]
    pub joycon: Option<String>,
}

/// A device signed in to the window from the network.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LanSession {
    /// Its public id (not its secret).
    pub id: String,
    /// The browser, such as "Safari on iPhone".
    pub agent: String,
    /// The address it was last seen from.
    pub ip: String,
}

/// The window opened to the network: who is signed in.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct LanDetail {
    /// Signed-in devices.
    #[serde(default)]
    pub sessions: Vec<LanSession>,
}

/// A newer Blueteeth the service found (`update.available` in the state).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Available {
    /// Its version, as `1.2.3`.
    pub version: String,
}

/// The service's look for new versions of Blueteeth.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct UpdateDetail {
    /// A newer version, verified; none when there isn't one or the check
    /// is off.
    #[serde(default)]
    pub available: Option<Available>,
}

/// The parts of `GET /api/v1/state` notifications use.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Detail {
    /// Every node.
    pub nodes: Vec<StateNode>,
    /// Every device.
    pub devices: Vec<StateDevice>,
    /// Devices signed in from the network (a service without it: none).
    #[serde(default)]
    pub lan: LanDetail,
    /// A newer Blueteeth (a service without the check: none).
    #[serde(default)]
    pub update: UpdateDetail,
}

/// What one poll found.
#[derive(Debug, Clone, Copy)]
pub enum Poll<'a> {
    /// The service didn't answer.
    Unreachable,
    /// The service answered; its full state, if that could be read too.
    Answered(Option<&'a Detail>),
}

/// The settings that decide what is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// "Notifications".
    pub level: Level,
    /// "Warn when battery is below", percent; 0 is off.
    pub battery_warning: u8,
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// What it's about (device address, node serial, or the service): the
    /// rate limit is per source.
    pub source: String,
    /// First line.
    pub title: String,
    /// Second line.
    pub body: String,
}

/// Remembers the last poll and what was recently shown.
#[derive(Debug, Default)]
pub struct Notifier {
    /// The last state read, to compare the next with; `None` when the next
    /// one only sets the starting point.
    last: Option<Detail>,
    /// The service has answered since it was last reported stopped.
    answered: bool,
    /// Polls in a row without an answer.
    misses: u32,
    /// Devices already warned about a low battery.
    warned_low: BTreeSet<String>,
    /// Devices said to need charging, and for which day.
    charge: BTreeMap<String, i64>,
    /// The newer Blueteeth last told of.
    told_version: Option<String>,
    /// When each source last had a notification.
    shown: BTreeMap<String, Instant>,
}

// =============================================================================
// Helpers
// =============================================================================

impl StateDevice {
    fn display_name(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    /// Below what it's warned about, if `usual` is that of all devices: none
    /// while such notifications are off.
    fn warned_below(&self, usual: Option<u8>) -> Option<u8> {
        let own = self.settings.battery_warning;
        usual.and_then(|usual| match own {
            Some(0) => None,
            own => Some(own.unwrap_or(usual)),
        })
    }
}

impl Detail {
    fn node_name<'a>(&'a self, serial: &'a str) -> &'a str {
        self.nodes
            .iter()
            .find(|n| n.serial == serial)
            .map_or(serial, |n| n.name.as_str())
    }

    fn device(&self, address: &str) -> Option<&StateDevice> {
        self.devices.iter().find(|d| d.address == address)
    }

    /// The other half of a Joy-Con pair used as one controller.
    fn mate(&self, device: &StateDevice) -> Option<&StateDevice> {
        let paired = device.settings.joycon.as_deref() == Some("pair");
        self.device(device.pair_with.as_deref().filter(|_| paired)?)
    }

    fn node(&self, serial: &str) -> Option<&StateNode> {
        self.nodes.iter().find(|n| n.serial == serial)
    }
}

fn notice(source: &str, title: String, body: String) -> Notice {
    Notice {
        source: source.to_owned(),
        title,
        body,
    }
}

/// Whether `node` is in the middle of a firmware update (sending through
/// confirming): it restarts, so its going away is expected.
fn updating(node: &StateNode) -> bool {
    node.update
        .as_ref()
        .is_some_and(|u| !matches!(u.state.as_str(), "idle" | "done" | "failed"))
}

/// Whether node `serial` is updating in `prev` or `next`.
fn updating_in(prev: &Detail, next: &Detail, serial: &str) -> bool {
    prev.node(serial).is_some_and(updating) || next.node(serial).is_some_and(updating)
}

/// Devices connecting and disconnecting between `prev` and `next`.
fn connection_notices(prev: &Detail, next: &Detail, out: &mut Vec<Notice>) {
    for device in &next.devices {
        let was = prev.device(&device.address).is_some_and(|d| d.connected);
        let name = device.display_name();
        if device.connected && !was {
            let body = match device.node.as_deref() {
                Some(serial) => format!("Through {}.", next.node_name(serial)),
                None => "Through a node.".to_owned(),
            };
            out.push(notice(&device.address, format!("{name} connected"), body));
        } else if !device.connected && was {
            // Its node restarting into new firmware: expected, not news.
            let through = prev.device(&device.address).and_then(|d| d.node.as_deref());
            if through.is_some_and(|serial| updating_in(prev, next, serial)) {
                continue;
            }
            let body = match prev.device(&device.address).and_then(|d| d.node.as_deref()) {
                Some(serial) => format!("It was connected through {}.", prev.node_name(serial)),
                None => "It is asleep now.".to_owned(),
            };
            out.push(notice(
                &device.address,
                format!("{name} disconnected"),
                body,
            ));
        }
    }
}

/// Updates failing between `prev` and `next`.
///
/// A node or server going offline is never a notification (owner,
/// 2026-12-17: laptops come and go): the window shows it as a dot and a
/// status line.
fn problem_notices(prev: &Detail, next: &Detail, out: &mut Vec<Notice>) {
    for node in &next.nodes {
        let Some(before) = prev.node(&node.serial) else {
            continue;
        };
        let failed = |n: &StateNode| n.update.as_ref().is_some_and(|u| u.state == "failed");
        if failed(node) && !failed(before) {
            let why = node
                .update
                .as_ref()
                .and_then(|u| u.error.clone())
                .unwrap_or_else(|| "See the Nodes page.".to_owned());
            out.push(notice(
                &node.serial,
                format!("Update of node {} failed", node.name),
                why,
            ));
        }
    }
}

/// Devices that signed in from the network between `prev` and `next`.
fn sign_in_notices(prev: &Detail, next: &Detail, out: &mut Vec<Notice>) {
    for session in &next.lan.sessions {
        if prev.lan.sessions.iter().any(|s| s.id == session.id) {
            continue;
        }
        out.push(notice(
            &format!("lan:{}", session.id),
            "A device signed in to Blueteeth".to_owned(),
            format!(
                "{} at {}. If that wasn't you, remove it under Network \u{2192} Phones.",
                session.agent, session.ip
            ),
        ));
    }
}

/// Whether `source` may have a notification at `now`: none in the last
/// [`PER_SOURCE_INTERVAL`].
fn due(shown: &BTreeMap<String, Instant>, source: &str, now: Instant) -> bool {
    shown
        .get(source)
        .is_none_or(|t| now.saturating_duration_since(*t) >= PER_SOURCE_INTERVAL)
}

/// Drops repeated texts, then sources shown within the last minute, then
/// folds what is left into one summary if there is too much.
fn tidy(notices: Vec<Notice>, shown: &mut BTreeMap<String, Instant>, now: Instant) -> Vec<Notice> {
    let mut seen = BTreeSet::new();
    let mut kept: Vec<Notice> = notices
        .into_iter()
        .filter(|n| seen.insert((n.title.clone(), n.body.clone())))
        .filter(|n| {
            let due = due(shown, &n.source, now);
            if due {
                shown.insert(n.source.clone(), now);
            }
            due
        })
        .collect();
    if kept.len() > MAX_PER_POLL {
        let more = kept.len() - (MAX_PER_POLL - 1);
        let mut lines: Vec<String> = kept
            .iter()
            .take(MAX_PER_POLL - 1)
            .map(|n| n.title.clone())
            .collect();
        lines.push(format!("and {more} more"));
        kept = vec![Notice {
            source: SERVICE_KEY.to_owned(),
            title: format!("Blueteeth: {} changes", kept.len()),
            body: lines.join("\n"),
        }];
    }
    kept
}

// =============================================================================
// Public API
// =============================================================================

impl Notifier {
    /// A notifier with nothing seen yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A notifier that has told of this newer version already.
    #[must_use]
    pub fn knowing(version: Option<String>) -> Self {
        Self {
            told_version: version,
            ..Self::default()
        }
    }

    /// The newer version last told of, to keep for the next start.
    #[must_use]
    pub fn told_version(&self) -> Option<&str> {
        self.told_version.as_deref()
    }

    /// Takes in one poll and returns what to show for it, given the
    /// settings now.
    pub fn observe(&mut self, poll: Poll<'_>, rules: Rules, now: Instant) -> Vec<Notice> {
        let detail = match poll {
            Poll::Unreachable => {
                self.misses = self.misses.saturating_add(1);
                if self.misses < MISSES_BEFORE_STOPPED {
                    return Vec::new();
                }
                // Start afresh when it comes back.
                self.last = None;
                if !std::mem::take(&mut self.answered) || !rules.level.service_stopped() {
                    return Vec::new();
                }
                let stopped = notice(
                    SERVICE_KEY,
                    "The Blueteeth service stopped answering".to_owned(),
                    "Devices can't connect until it runs again.".to_owned(),
                );
                return tidy(vec![stopped], &mut self.shown, now);
            }
            Poll::Answered(detail) => {
                self.misses = 0;
                self.answered = true;
                detail
            }
        };
        if !rules.level.any() {
            // Start afresh if they are turned on again.
            self.last = None;
            return Vec::new();
        }
        let Some(next) = detail else {
            return Vec::new(); // compare the next one with the last good one
        };
        let threshold = rules.level.battery_threshold(rules.battery_warning);
        if threshold.is_some() {
            self.warned_low.retain(|address| {
                next.device(address).is_some_and(|d| {
                    let rearm = d.warned_below(threshold);
                    let rearm = rearm.map(|t| t.saturating_add(BATTERY_REARM));
                    rearm.is_some_and(|t| d.battery.is_none_or(|b| b < t))
                })
            });
        }

        let mut out = Vec::new();
        match self.last.as_ref() {
            Some(prev) => {
                if rules.level.connections() {
                    connection_notices(prev, next, &mut out);
                }
                for device in next.devices.iter().filter(|d| d.connected) {
                    let low = device.warned_below(threshold);
                    let Some(battery) = device.battery.filter(|b| low.is_some_and(|t| *b < t))
                    else {
                        continue;
                    };
                    // Counted as warned only if it will be shown: the
                    // device may have just had another notification.
                    let free = due(&self.shown, &device.address, now)
                        && !out.iter().any(|n| n.source == device.address);
                    if free && self.warned_low.insert(device.address.clone()) {
                        out.push(notice(
                            &device.address,
                            format!("{} battery low", device.display_name()),
                            format!("{battery} % left."),
                        ));
                    }
                }
                if rules.level.update_failed() {
                    problem_notices(prev, next, &mut out);
                }
                if rules.level.sign_ins() {
                    sign_in_notices(prev, next, &mut out);
                }
            }
            None => {
                // The starting point: what is already low isn't news.
                for device in &next.devices {
                    let low = device.warned_below(threshold);
                    if device.battery.is_some_and(|b| low.is_some_and(|t| b < t)) {
                        self.warned_low.insert(device.address.clone());
                    }
                }
            }
        }
        if rules.level.charge() {
            self.charge_notices(next, now, &mut out);
        }
        if rules.level.new_version() {
            self.update_notices(next, now, &mut out);
        }
        self.last = Some(next.clone());
        tidy(out, &mut self.shown, now)
    }
}

const WEEKDAYS: [&str; 7] = [
    "Mondays",
    "Tuesdays",
    "Wednesdays",
    "Thursdays",
    "Fridays",
    "Saturdays",
    "Sundays",
];

/// "about 3 hours": how long a battery lasts.
fn about(seconds: u32) -> String {
    let minutes = seconds / 60;
    match (minutes + 30) / 60 {
        0 => format!("about {} minutes", (minutes / 5 * 5).max(5)),
        1 => "about an hour".to_owned(),
        hours => format!("about {hours} hours"),
    }
}

impl Notifier {
    /// A newer Blueteeth that wasn't told of yet.
    fn update_notices(&mut self, next: &Detail, now: Instant, out: &mut Vec<Notice>) {
        let Some(available) = &next.update.available else {
            return;
        };
        // Counted as told only if it will be shown.
        if self.told_version.as_ref() == Some(&available.version)
            || !due(&self.shown, UPDATE_KEY, now)
        {
            return;
        }
        self.told_version = Some(available.version.clone());
        out.push(notice(
            UPDATE_KEY,
            format!("Blueteeth {} is available", available.version),
            "Home in the Blueteeth window says what's new.".to_owned(),
        ));
    }

    /// Devices to charge tonight, each once for the day it's needed on. A
    /// Joy-Con pair counts as one, by the half that runs out first.
    fn charge_notices(&mut self, next: &Detail, now: Instant, out: &mut Vec<Notice>) {
        for device in &next.devices {
            let Some(charge) = device.charge else {
                continue;
            };
            let mate = next.mate(device);
            let halves = || std::iter::once(device).chain(mate);
            let free = halves().all(|d| {
                due(&self.shown, &d.address, now) && !out.iter().any(|n| n.source == d.address)
            });
            if !free || halves().any(|d| self.charge.get(&d.address) == Some(&charge.day)) {
                continue;
            }
            for half in halves() {
                self.charge.insert(half.address.clone(), charge.day);
            }
            let left = halves()
                .filter(|d| d.charge.is_some())
                .filter_map(|d| d.last_battery?.left_s)
                .min();
            let left = left.map_or("Its battery is low.".to_owned(), |s| {
                format!("Its battery lasts {} more.", about(s))
            });
            let day = WEEKDAYS.get(charge.weekday).unwrap_or(&"that day");
            out.push(notice(
                &device.address,
                format!("Charge {} tonight", device.display_name()),
                format!("{left} You usually play on {day}."),
            ));
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;

    /// What "Problems only" used to show: failed updates, the service
    /// stopping, sign-ins and new versions.
    fn problems() -> Level {
        Level {
            on: true,
            update_failed: true,
            service_stopped: true,
            sign_ins: true,
            new_version: true,
            ..Level::default()
        }
    }

    /// Low battery and the problems.
    fn battery() -> Level {
        Level {
            battery: true,
            ..problems()
        }
    }

    const ALL: Rules = Rules {
        level: Level::all(),
        battery_warning: 20,
    };

    fn node(serial: &str, plugged_in: bool, update: &str) -> StateNode {
        StateNode {
            serial: serial.to_owned(),
            name: format!("Room {serial}"),
            plugged_in,
            update: Some(StateUpdate {
                state: update.to_owned(),
                error: None,
            }),
        }
    }

    fn device(address: &str, node: Option<&str>, battery: Option<u8>) -> StateDevice {
        StateDevice {
            address: address.to_owned(),
            name: format!("Pad {address}"),
            label: None,
            connected: node.is_some(),
            node: node.map(str::to_owned),
            battery,
            pair_with: None,
            settings: OwnSettings::default(),
            last_battery: None,
            charge: None,
        }
    }

    fn detail(nodes: Vec<StateNode>, devices: Vec<StateDevice>) -> Detail {
        Detail {
            nodes,
            devices,
            lan: LanDetail::default(),
            update: UpdateDetail::default(),
        }
    }

    fn base() -> Detail {
        detail(
            vec![node("N1", true, "idle")],
            vec![device("A", Some("N1"), Some(80)), device("B", None, None)],
        )
    }

    /// Feeds `before` then `after` to a fresh notifier, a second apart.
    fn diff(before: &Detail, after: &Detail, rules: Rules) -> Vec<Notice> {
        let mut n = Notifier::new();
        let t = Instant::now();
        assert!(n.observe(Poll::Answered(Some(before)), rules, t).is_empty());
        n.observe(
            Poll::Answered(Some(after)),
            rules,
            t + Duration::from_secs(2),
        )
    }

    fn titles(notices: &[Notice]) -> Vec<&str> {
        notices.iter().map(|n| n.title.as_str()).collect()
    }

    #[test]
    fn parses_the_service_state_and_ignores_the_rest() {
        let json = r#"{
            "service": {"version": "0.1"}, "features": {"ota": true}, "players": [],
            "nodes": [{"serial": "S1", "name": "Den", "plugged_in": true, "firmware": "0.11.9",
                       "update": {"state": "failed", "percent": 40, "error": "CRC", "version": "0.12.0"}}],
            "devices": [{"address": "AA", "name": "Pro Controller", "label": "Mine",
                         "connected": true, "node": "S1", "battery": 12, "rssi": -60}]
        }"#;
        let d: Detail = serde_json::from_str(json).unwrap();
        assert_eq!(
            d.nodes[0].update.as_ref().unwrap().error.as_deref(),
            Some("CRC")
        );
        assert_eq!(d.devices[0].display_name(), "Mine");
        assert_eq!(d.devices[0].battery, Some(12));
    }

    #[test]
    fn nothing_at_start_however_things_stand() {
        let mut busy = base();
        busy.devices[0].battery = Some(5);
        busy.nodes[0].update.as_mut().unwrap().state = "failed".to_owned();
        let mut n = Notifier::new();
        assert!(
            n.observe(Poll::Answered(Some(&busy)), ALL, Instant::now())
                .is_empty()
        );
    }

    #[test]
    fn connections_level_shows_connects_and_disconnects() {
        let mut after = base();
        after.devices[0] = device("A", None, Some(80));
        after.devices[1] = device("B", Some("N1"), None);
        let shown = diff(&base(), &after, ALL);
        assert_eq!(titles(&shown), ["Pad A disconnected", "Pad B connected"]);
        assert_eq!(shown[0].body, "It was connected through Room N1.");
        assert_eq!(shown[1].body, "Through Room N1.");
    }

    #[test]
    fn a_device_seen_for_the_first_time_connected_is_a_connect() {
        let mut after = base();
        after.devices.push(device("C", Some("N1"), None));
        assert_eq!(titles(&diff(&base(), &after, ALL)), ["Pad C connected"]);
    }

    #[test]
    fn lower_levels_skip_connections() {
        let mut after = base();
        after.devices[1] = device("B", Some("N1"), None);
        for level in [battery(), problems(), Level::default()] {
            let rules = Rules {
                level,
                battery_warning: 20,
            };
            assert!(diff(&base(), &after, rules).is_empty(), "{level:?}");
        }
    }

    #[test]
    fn charging_is_said_once_for_each_day_it_is_needed_on() {
        let rules = Rules {
            level: Level::all(),
            battery_warning: 20,
        };
        let mut n = Notifier::new();
        let t = Instant::now();
        let mut on = |day, after| {
            let mut d = base();
            d.devices[0].last_battery = Some(LastBattery { left_s: Some(3700) });
            d.devices[0].charge = Some(Charge { day, weekday: 4 });
            let at = t + Duration::from_secs(after);
            n.observe(Poll::Answered(Some(&d)), rules, at)
        };
        let said = on(7, 0);
        assert_eq!(titles(&said), ["Charge Pad A tonight"]);
        assert_eq!(
            said[0].body,
            "Its battery lasts about an hour more. You usually play on Fridays."
        );
        assert!(on(7, 4000).is_empty());
        assert_eq!(on(14, 8000).len(), 1);
    }

    #[test]
    fn a_joy_con_pair_is_to_be_charged_once_by_its_emptier_half() {
        let pair = |left: u32, right: u32, joycon: &str| {
            let mut d = base();
            for (at, mate, left_s) in [(0, "B", left), (1, "A", right)] {
                let half = &mut d.devices[at];
                half.label = Some("Joy-Con (L) + (R)".to_owned());
                half.pair_with = Some(mate.to_owned());
                half.settings.joycon = Some(joycon.to_owned());
                half.last_battery = Some(LastBattery {
                    left_s: Some(left_s),
                });
                half.charge = Some(Charge { day: 7, weekday: 4 });
            }
            d
        };
        let t = Instant::now();
        let mut n = Notifier::new();
        let said = n.observe(Poll::Answered(Some(&pair(3 * 3600, 3600, "pair"))), ALL, t);
        assert_eq!(titles(&said), ["Charge Joy-Con (L) + (R) tonight"]);
        assert!(said[0].body.contains("about an hour"), "{}", said[0].body);
        // The other half runs out first now: still said.
        let later = t + Duration::from_secs(4000);
        let now = pair(1800, 3600, "pair");
        assert!(n.observe(Poll::Answered(Some(&now)), ALL, later).is_empty());
        // Used one by one, each is a device of its own.
        let single = pair(3 * 3600, 3600, "single");
        let said = Notifier::new().observe(Poll::Answered(Some(&single)), ALL, t);
        assert_eq!(said.len(), 2);
    }

    #[test]
    fn battery_warns_once_when_it_falls_below() {
        let rules = Rules {
            level: battery(),
            battery_warning: 20,
        };
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let with = |b| {
            let mut d = base();
            d.devices[0].battery = Some(b);
            d
        };
        assert!(
            n.observe(Poll::Answered(Some(&with(25))), rules, t)
                .is_empty()
        );
        assert!(
            n.observe(Poll::Answered(Some(&with(20))), rules, at(2))
                .is_empty()
        );
        let low = n.observe(Poll::Answered(Some(&with(19))), rules, at(4));
        assert_eq!(titles(&low), ["Pad A battery low"]);
        assert_eq!(low[0].body, "19 % left.");
        // Still low, or wobbling just above: no more, even after a minute.
        assert!(
            n.observe(Poll::Answered(Some(&with(21))), rules, at(100))
                .is_empty()
        );
        assert!(
            n.observe(Poll::Answered(Some(&with(18))), rules, at(200))
                .is_empty()
        );
        // Charged well above, then low again: warns again.
        assert!(
            n.observe(Poll::Answered(Some(&with(60))), rules, at(300))
                .is_empty()
        );
        let again = n.observe(Poll::Answered(Some(&with(10))), rules, at(400));
        assert_eq!(titles(&again), ["Pad A battery low"]);
    }

    #[test]
    fn battery_level_with_the_warning_off_uses_15_percent() {
        let rules = Rules {
            level: battery(),
            battery_warning: 0,
        };
        let mut after = base();
        after.devices[0].battery = Some(16);
        assert!(diff(&base(), &after, rules).is_empty());
        after.devices[0].battery = Some(14);
        assert_eq!(titles(&diff(&base(), &after, rules)), ["Pad A battery low"]);
        // "Problems only" never warns about batteries.
        let problems = Rules {
            level: problems(),
            battery_warning: 20,
        };
        assert!(diff(&base(), &after, problems).is_empty());
    }

    #[test]
    fn a_node_restarting_for_its_update_raises_nothing() {
        let rules = Rules {
            level: Level::all(),
            battery_warning: 20,
        };
        let mut before = base();
        before.nodes[0].update = Some(StateUpdate {
            state: "confirming".to_owned(),
            error: None,
        });
        let mut after = before.clone();
        after.nodes[0].plugged_in = false;
        after.devices[0].connected = false;
        assert!(titles(&diff(&before, &after, rules)).is_empty());
    }

    #[test]
    fn a_node_going_offline_is_quiet_and_a_failed_update_is_said() {
        let rules = Rules {
            level: problems(),
            battery_warning: 20,
        };
        let mut after = base();
        after.nodes[0].plugged_in = false;
        after.nodes[0].update = Some(StateUpdate {
            state: "failed".to_owned(),
            error: Some("The node didn't come back".to_owned()),
        });
        after.devices[0] = device("A", None, Some(80));
        let shown = diff(&base(), &after, rules);
        // Going offline is quiet; the failed update is said.
        assert_eq!(titles(&shown), ["Update of node Room N1 failed"]);

        let mut failed = base();
        failed.nodes[0].update.as_mut().unwrap().state = "failed".to_owned();
        let shown = diff(&base(), &failed, rules);
        assert_eq!(titles(&shown), ["Update of node Room N1 failed"]);
        assert_eq!(shown[0].body, "See the Nodes page.");
    }

    #[test]
    fn service_stopping_needs_two_misses_and_is_said_once() {
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let rules = Rules {
            level: problems(),
            battery_warning: 20,
        };
        // Not running when the tray starts: nothing to say.
        assert!(n.observe(Poll::Unreachable, rules, t).is_empty());
        assert!(n.observe(Poll::Unreachable, rules, at(2)).is_empty());
        assert!(
            n.observe(Poll::Answered(Some(&base())), rules, at(4))
                .is_empty()
        );
        // One slow reply isn't a stop.
        assert!(n.observe(Poll::Unreachable, rules, at(6)).is_empty());
        assert!(
            n.observe(Poll::Answered(Some(&base())), rules, at(8))
                .is_empty()
        );
        assert!(n.observe(Poll::Unreachable, rules, at(10)).is_empty());
        let stopped = n.observe(Poll::Unreachable, rules, at(12));
        assert_eq!(
            titles(&stopped),
            ["The Blueteeth service stopped answering"]
        );
        assert!(n.observe(Poll::Unreachable, rules, at(14)).is_empty());
        assert!(n.observe(Poll::Unreachable, rules, at(100)).is_empty());
    }

    #[test]
    fn coming_back_is_a_fresh_start() {
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert!(n.observe(Poll::Answered(Some(&base())), ALL, t).is_empty());
        n.observe(Poll::Unreachable, ALL, at(2));
        n.observe(Poll::Unreachable, ALL, at(4));
        let mut changed = base();
        changed.devices[1] = device("B", Some("N1"), None);
        assert!(
            n.observe(Poll::Answered(Some(&changed)), ALL, at(6))
                .is_empty()
        );
    }

    #[test]
    fn off_shows_nothing_and_turning_on_starts_afresh() {
        let off = Rules {
            level: Level::default(),
            battery_warning: 20,
        };
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert!(n.observe(Poll::Answered(Some(&base())), ALL, t).is_empty());
        n.observe(Poll::Answered(None), off, at(2));
        let mut changed = base();
        changed.devices[1] = device("B", Some("N1"), None);
        assert!(
            n.observe(Poll::Answered(Some(&changed)), ALL, at(4))
                .is_empty()
        );
        n.observe(Poll::Unreachable, off, at(6));
        assert!(n.observe(Poll::Unreachable, off, at(8)).is_empty());
    }

    #[test]
    fn one_per_device_a_minute() {
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let on = base();
        let mut off = base();
        off.devices[0] = device("A", None, None);
        n.observe(Poll::Answered(Some(&on)), ALL, t);
        assert_eq!(n.observe(Poll::Answered(Some(&off)), ALL, at(2)).len(), 1);
        assert!(n.observe(Poll::Answered(Some(&on)), ALL, at(4)).is_empty());
        assert!(
            n.observe(Poll::Answered(Some(&off)), ALL, at(30))
                .is_empty()
        );
        assert_eq!(n.observe(Poll::Answered(Some(&on)), ALL, at(62)).len(), 1);
    }

    #[test]
    fn a_device_connecting_with_a_low_battery_is_warned_about_after_the_minute() {
        let mut n = Notifier::new();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        n.observe(Poll::Answered(Some(&base())), ALL, t);
        let mut on = base();
        on.devices[1] = device("B", Some("N1"), Some(10));
        let shown = n.observe(Poll::Answered(Some(&on)), ALL, at(2));
        assert_eq!(titles(&shown), ["Pad B connected"]);
        assert!(n.observe(Poll::Answered(Some(&on)), ALL, at(4)).is_empty());
        let shown = n.observe(Poll::Answered(Some(&on)), ALL, at(62));
        assert_eq!(titles(&shown), ["Pad B battery low"]);
        assert!(
            n.observe(Poll::Answered(Some(&on)), ALL, at(130))
                .is_empty()
        );
    }

    #[test]
    fn a_failed_state_read_keeps_the_last_one() {
        let mut n = Notifier::new();
        let t = Instant::now();
        n.observe(Poll::Answered(Some(&base())), ALL, t);
        n.observe(Poll::Answered(None), ALL, t + Duration::from_secs(2));
        let mut changed = base();
        changed.devices[1] = device("B", Some("N1"), None);
        let shown = n.observe(
            Poll::Answered(Some(&changed)),
            ALL,
            t + Duration::from_secs(4),
        );
        assert_eq!(titles(&shown), ["Pad B connected"]);
    }

    #[test]
    fn same_text_twice_shows_once_and_many_become_a_summary() {
        let mut pair = base();
        pair.devices = vec![device("L", None, None), device("R", None, None)];
        for d in &mut pair.devices {
            d.label = Some("Joy-Con (L) + (R)".to_owned());
        }
        let mut connected = pair.clone();
        for d in &mut connected.devices {
            d.connected = true;
            d.node = Some("N1".to_owned());
        }
        assert_eq!(
            titles(&diff(&pair, &connected, ALL)),
            ["Joy-Con (L) + (R) connected"]
        );

        let many = |on: bool| {
            let mut d = base();
            d.devices = (0..5)
                .map(|i| device(&format!("D{i}"), on.then_some("N1"), None))
                .collect();
            d
        };
        let shown = diff(&many(true), &many(false), ALL);
        assert_eq!(titles(&shown), ["Blueteeth: 5 changes"]);
        assert_eq!(
            shown[0].body,
            "Pad D0 disconnected\nPad D1 disconnected\nand 3 more"
        );
    }

    #[test]
    fn a_device_signing_in_from_the_network_is_shown_unless_off() {
        let before = base();
        let mut after = base();
        after.lan.sessions.push(LanSession {
            id: "0123456789abcdef".into(),
            agent: "Safari on iPhone".into(),
            ip: "192.168.1.30".into(),
        });
        let problems = Rules {
            level: problems(),
            battery_warning: 0,
        };
        let shown = diff(&before, &after, problems);
        assert_eq!(titles(&shown), ["A device signed in to Blueteeth"]);
        assert!(shown[0].body.contains("Safari on iPhone at 192.168.1.30"));
        // Already signed in: nothing new.
        assert!(diff(&after, &after, problems).is_empty());
        let off = Rules {
            level: Level::default(),
            battery_warning: 0,
        };
        assert!(diff(&before, &after, off).is_empty());
        // A state without `lan` (an older service) still reads.
        let old: Detail = serde_json::from_str(r#"{"nodes": [], "devices": []}"#).unwrap();
        assert!(old.lan.sessions.is_empty());
    }

    #[test]
    fn a_device_is_warned_about_at_its_own_level() {
        let with = |own: Option<u8>, battery: u8| {
            let mut pad = device("A", Some("N"), Some(battery));
            pad.settings.battery_warning = own;
            detail(vec![node("N", true, "idle")], vec![pad])
        };
        let rules = Rules {
            level: battery(),
            battery_warning: 20,
        };
        for (own, left, shown) in [
            (None, 19, 1),
            (Some(40), 39, 1),
            (Some(10), 19, 0),
            (Some(10), 9, 1),
            (Some(0), 1, 0),
        ] {
            let notices = diff(&with(own, 90), &with(own, left), rules);
            assert_eq!(notices.len(), shown, "{own:?} {left}");
        }
        let off = Rules {
            level: problems(),
            ..rules
        };
        assert!(diff(&with(Some(40), 90), &with(Some(40), 5), off).is_empty());
        let read = r#"{"address": "A", "name": "Pad", "connected": true,
            "settings": {"player": "auto", "battery_warning": 30}}"#;
        let read: StateDevice = serde_json::from_str(read).unwrap();
        assert_eq!(read.warned_below(Some(20)), Some(30));
    }

    #[test]
    fn a_newer_blueteeth_is_shown_once_unless_off() {
        let before = base();
        let mut after = base();
        after.update.available = Some(Available {
            version: "1.2.0".into(),
        });
        let problems = Rules {
            level: problems(),
            battery_warning: 0,
        };
        assert_eq!(
            titles(&diff(&before, &after, problems)),
            ["Blueteeth 1.2.0 is available"]
        );
        // Found before the tray started: told then, and once.
        let t = Instant::now();
        let later = t + Duration::from_secs(100);
        let mut n = Notifier::new();
        assert_eq!(
            n.observe(Poll::Answered(Some(&after)), problems, t).len(),
            1
        );
        assert!(
            n.observe(Poll::Answered(Some(&after)), problems, later)
                .is_empty()
        );
        // Nor again after the tray has started again.
        let mut n = Notifier::knowing(n.told_version().map(str::to_owned));
        assert!(
            n.observe(Poll::Answered(Some(&after)), problems, t)
                .is_empty()
        );
        let off = Rules {
            level: Level::default(),
            battery_warning: 0,
        };
        assert!(diff(&before, &after, off).is_empty());
        // The service's shape: extra fields are ignored.
        let read: Detail = serde_json::from_str(
            r#"{"nodes": [], "devices": [], "update": {"on": true, "current": "0.1.0",
                "available": {"version": "1.2.0", "notes_url": "https://x"}, "checked": null}}"#,
        )
        .unwrap();
        assert_eq!(read.update.available.unwrap().version, "1.2.0");
    }
}
