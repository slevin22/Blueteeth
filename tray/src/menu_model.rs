//! What the tray menu says, worked out from the service state. Pure: the
//! event loop turns these entries into a real menu (`main.rs`).
//!
//! Layout, top to bottom:
//!
//! ```text
//! Blueteeth: 2 devices connected            status line (not clickable)
//! ──────────
//! Desk to sofa                            the quick switches, if there are any
//! ──────────
//! Devices  ▸                              each device and where it's connected
//! Nodes    ▸                              each node and what it carries
//! ──────────
//! Open Blueteeth                            the Blueteeth window (also a double click)
//! Add device…
//! Service  ▸                              start, stop, restart (installed service only)
//! ──────────
//! ✓ Disable playing on this PC
//! ✓ Start tray icon at sign-in
//! Quit tray icon                          the service keeps running
//! ```
//!
//! A click on a device that plays on another computer asks, in a pop-up,
//! whether to play it here instead ([`steal_question`]).
//!
//! Devices and nodes keep the service's order, so nothing moves around
//! between refreshes. When the service isn't answering, the same items stay
//! in place, greyed out, and say why.

// =============================================================================
// Imports
// =============================================================================

use crate::status::{ServiceState, Status};

// =============================================================================
// Types
// =============================================================================

/// Something the user can choose from the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Open the service's web page.
    Open,
    /// Open the web page's pairing screen.
    AddDevice,
    /// Have the device at this Bluetooth address, which plays on another
    /// computer, play on this one.
    Steal(String),
    /// Run the quick switch with this id.
    Quick(String),
    /// Start the Windows service.
    StartService,
    /// Stop the Windows service.
    StopService,
    /// Restart the Windows service.
    RestartService,
    /// Have devices play on this PC, or not.
    TogglePlaying,
    /// Turn starting the tray at sign-in on or off.
    ToggleAutostart,
    /// Close the tray icon (not the service).
    Quit,
}

/// One menu line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Text that can't be clicked.
    Info(String),
    /// A dividing line.
    Separator,
    /// A clickable item, greyed out when not `enabled`.
    Item {
        /// What it does.
        action: Action,
        /// What it says.
        label: String,
        /// Whether it can be chosen now.
        enabled: bool,
    },
    /// An item with a tick.
    Check {
        /// What it does.
        action: Action,
        /// What it says.
        label: String,
        /// Whether the tick shows.
        checked: bool,
        /// Whether it can be changed now.
        enabled: bool,
    },
    /// An item that opens a further list.
    Submenu {
        /// What it says.
        label: String,
        /// Whether it opens.
        enabled: bool,
        /// Its lines.
        entries: Vec<Entry>,
    },
}

// =============================================================================
// Constants
// =============================================================================

const ACTIONS: [(Action, &str); 8] = [
    (Action::Open, "open"),
    (Action::AddDevice, "add-device"),
    (Action::StartService, "service-start"),
    (Action::StopService, "service-stop"),
    (Action::RestartService, "service-restart"),
    (Action::TogglePlaying, "playing"),
    (Action::ToggleAutostart, "autostart"),
    (Action::Quit, "quit"),
];

/// Before the address in the menu ID of [`Action::Steal`].
const STEAL_ID: &str = "steal:";

/// Before the id in the menu ID of [`Action::Quick`].
const QUICK_ID: &str = "quick:";

/// More quick switches than this go in a menu of their own.
const QUICK_IN_MENU: usize = 4;

const DEMO_SUFFIX: &str = " (demo data)";

/// After what only an administrator's account may do.
const ASK_ADMIN: &str = " (ask an administrator of this PC)";

// =============================================================================
// Helpers
// =============================================================================

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// `text` as a menu label that shows it as it is: both Windows and the
/// Linux tray take a single `&` for "underline the next letter", and `&&`
/// for the sign itself.
fn literal(text: &str) -> String {
    text.replace('&', "&&")
}

fn device_entries(status: &Status) -> Vec<Entry> {
    if status.devices.is_empty() {
        return vec![Entry::Info("No devices paired yet".to_owned())];
    }
    status
        .devices
        .iter()
        .map(|device| {
            let mut place = match device.node.as_deref() {
                Some(serial) => {
                    let node = status.node_name(serial).unwrap_or(serial);
                    format!("connected through {node}")
                }
                None => "asleep".to_owned(),
            };
            if let Some(computer) = &device.plays_on {
                place = format!("{place}, plays on {computer}");
            }
            let label = literal(&format!("{}: {place}", device.name));
            match &device.plays_on {
                Some(_) if device.can_steal => Entry::Item {
                    action: Action::Steal(device.address.clone()),
                    label: format!("{label}…"),
                    enabled: true,
                },
                _ => Entry::Info(label),
            }
        })
        .collect()
}

fn node_entries(status: &Status) -> Vec<Entry> {
    if status.nodes.is_empty() {
        return vec![Entry::Info("No nodes connected yet".to_owned())];
    }
    status
        .nodes
        .iter()
        .map(|node| {
            let state = if node.plugged_in {
                match status.devices_on(&node.serial) {
                    0 => "connected, no devices".to_owned(),
                    count => format!("connected, {}", plural(count, "device", "devices")),
                }
            } else {
                "offline".to_owned()
            };
            Entry::Info(literal(&format!("{}: {state}", node.name)))
        })
        .collect()
}

// =============================================================================
// Public API
// =============================================================================

impl Action {
    /// The menu ID that stands for this action.
    #[must_use]
    pub fn id(&self) -> String {
        if let Self::Steal(address) = self {
            return format!("{STEAL_ID}{address}");
        }
        if let Self::Quick(id) = self {
            return format!("{QUICK_ID}{id}");
        }
        ACTIONS
            .iter()
            .find(|(action, _)| action == self)
            .map_or_else(String::new, |(_, id)| (*id).to_owned())
    }

    /// The action a menu ID stands for, if any.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        if let Some(address) = id.strip_prefix(STEAL_ID) {
            return Some(Self::Steal(address.to_owned()));
        }
        if let Some(id) = id.strip_prefix(QUICK_ID) {
            return Some(Self::Quick(id.to_owned()));
        }
        ACTIONS
            .iter()
            .find(|(_, known)| *known == id)
            .map(|(action, _)| action.clone())
    }
}

/// What to ask before the device at `address` is taken from the computer it
/// plays on; `None` if it can't be (any more).
#[must_use]
pub fn steal_question(status: &Status, address: &str) -> Option<String> {
    let device = status.devices.iter().find(|d| d.address == address)?;
    let computer = device.plays_on.as_ref().filter(|_| device.can_steal)?;
    Some(format!(
        "Play {} on this PC?\n\nIt plays on {computer} now.",
        device.name
    ))
}

/// One line saying how things stand: the menu's first line and the icon's
/// tooltip.
#[must_use]
pub fn summary(state: &ServiceState, demo: bool) -> String {
    let text = match state {
        ServiceState::Checking => "Blueteeth: checking the service…".to_owned(),
        ServiceState::Unreachable => "Blueteeth: the service isn't running".to_owned(),
        ServiceState::Running(status) if status.plugged_in_count() == 0 => {
            "Blueteeth: no node connected".to_owned()
        }
        ServiceState::Running(status) => match status.connected_count() {
            0 => "Blueteeth: no devices connected".to_owned(),
            count => format!(
                "Blueteeth: {} connected",
                plural(count, "device", "devices")
            ),
        },
    };
    if demo { text + DEMO_SUFFIX } else { text }
}

/// The Service submenu's lines: Start while the service doesn't answer,
/// Stop and Restart while it does.
fn service_entries(state: &ServiceState) -> Vec<Entry> {
    let up = matches!(state, ServiceState::Running(_));
    let down = matches!(state, ServiceState::Unreachable);
    let item = |action, label: &str, enabled| Entry::Item {
        action,
        label: label.to_owned(),
        enabled,
    };
    vec![
        item(Action::StartService, "Start the service", down),
        item(Action::StopService, "Stop the service", up),
        item(Action::RestartService, "Restart the service", up),
    ]
}

/// "Add device…", greyed out on a client, where the window has no pairing
/// screen.
fn add_device_entry(running: Option<&Status>, why_not: &str) -> Entry {
    let why = match running {
        None => why_not,
        Some(status) if status.is_client() => " (do it on a server)",
        Some(status) if status.limited => ASK_ADMIN,
        Some(_) => "",
    };
    Entry::Item {
        action: Action::AddDevice,
        label: format!("Add device…{why}"),
        enabled: why.is_empty(),
    }
}

/// "Disable playing on this PC", ticked while no device plays here; greyed out
/// with the reason where it can't be changed.
fn playing_entry(running: Option<&Status>, why_not: &str) -> Entry {
    let playing = running.and_then(|s| s.playing.as_ref());
    let why = match (running, playing) {
        (None, _) => why_not.to_owned(),
        (Some(status), _) if status.limited => ASK_ADMIN.to_owned(),
        (Some(_), None) => " (update the service)".to_owned(),
        (Some(_), Some(p)) => p
            .fixed
            .as_ref()
            .map(|why| format!(" ({why})"))
            .unwrap_or_default(),
    };
    Entry::Check {
        action: Action::TogglePlaying,
        enabled: why.is_empty(),
        label: format!("Disable playing on this PC{why}"),
        checked: playing.is_some_and(|p| p.disabled),
    }
}

/// The quick switches and the line below them, or nothing without any.
fn quick_entries(status: &Status) -> Vec<Entry> {
    let mut items: Vec<Entry> = status
        .quick
        .iter()
        .map(|quick| Entry::Item {
            action: Action::Quick(quick.id.clone()),
            label: literal(&quick.name),
            enabled: true,
        })
        .collect();
    if items.is_empty() {
        return items;
    }
    if items.len() > QUICK_IN_MENU {
        items = vec![Entry::Submenu {
            label: "Quick switches".to_owned(),
            enabled: true,
            entries: items,
        }];
    }
    items.push(Entry::Separator);
    items
}

/// Every line of the menu, top to bottom; with `service`, the Windows
/// service's Start, Stop and Restart.
#[must_use]
pub fn build(state: &ServiceState, autostart: bool, demo: bool, service: bool) -> Vec<Entry> {
    let running = match state {
        ServiceState::Running(status) => Some(status),
        ServiceState::Checking | ServiceState::Unreachable => None,
    };
    let why_not = match state {
        ServiceState::Checking => " (checking the service…)",
        _ => " (service not running)",
    };
    let item = |action, label: &str| Entry::Item {
        action,
        label: match running {
            Some(_) => label.to_owned(),
            None => format!("{label}{why_not}"),
        },
        enabled: running.is_some(),
    };

    let mut entries = vec![Entry::Info(summary(state, demo)), Entry::Separator];
    entries.extend(running.map(quick_entries).unwrap_or_default());
    entries.extend([
        Entry::Submenu {
            label: "Devices".to_owned(),
            enabled: running.is_some(),
            entries: running.map(device_entries).unwrap_or_default(),
        },
        Entry::Submenu {
            label: "Nodes".to_owned(),
            enabled: running.is_some(),
            entries: running.map(node_entries).unwrap_or_default(),
        },
        Entry::Separator,
        item(Action::Open, "Open Blueteeth"),
        add_device_entry(running, why_not),
    ]);
    if service {
        entries.push(Entry::Submenu {
            label: "Service".to_owned(),
            enabled: !matches!(state, ServiceState::Checking),
            entries: service_entries(state),
        });
    }
    entries.extend([
        Entry::Separator,
        playing_entry(running, why_not),
        Entry::Check {
            action: Action::ToggleAutostart,
            label: "Start tray icon at sign-in".to_owned(),
            checked: autostart,
            enabled: true,
        },
        Entry::Item {
            action: Action::Quit,
            label: "Quit tray icon".to_owned(),
            enabled: true,
        },
    ]);
    entries
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::status::{Device, Node, Quick};

    fn submenu<'a>(entries: &'a [Entry], name: &str) -> &'a [Entry] {
        entries
            .iter()
            .find_map(|e| match e {
                Entry::Submenu { label, entries, .. } if label == name => Some(entries.as_slice()),
                _ => None,
            })
            .unwrap()
    }

    fn info(entries: &[Entry]) -> Vec<&str> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Info(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn enabled(entries: &[Entry], wanted: Action) -> bool {
        entries
            .iter()
            .find_map(|e| match e {
                Entry::Item {
                    action, enabled, ..
                } if *action == wanted => Some(*enabled),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn a_limited_account_moves_devices_and_changes_nothing() {
        let mut status = Status::demo();
        status.limited = true;
        let entries = build(&ServiceState::Running(status), true, false, false);
        assert!(!enabled(&entries, Action::AddDevice));
        assert!(enabled(&entries, Action::Open));
        assert!(entries.iter().any(|e| matches!(e,
            Entry::Check { action: Action::TogglePlaying, enabled: false, label, .. }
                if label.ends_with(ASK_ADMIN))));
        let devices = submenu(&entries, "Devices");
        assert!(
            devices
                .iter()
                .any(|e| matches!(e, Entry::Item { enabled: true, .. }))
        );
    }

    #[test]
    fn action_ids_round_trip() {
        for (action, _) in ACTIONS {
            assert_eq!(Action::from_id(&action.id()), Some(action));
        }
        assert_eq!(Action::from_id("nonsense"), None);
        let steal = Action::Steal("28:CD:C1:00:00:A1".to_owned());
        assert_eq!(Action::from_id(&steal.id()), Some(steal));
        let quick = Action::Quick("0000000a".to_owned());
        assert_eq!(Action::from_id(&quick.id()), Some(quick));
    }

    #[test]
    fn quick_switches_come_before_the_devices() {
        let mut status = Status::demo();
        let quick = |n: usize| Quick {
            id: format!("0000000{n}"),
            name: format!("Switch {n}"),
        };
        status.quick = vec![quick(1), quick(2)];
        let menu = build(&ServiceState::Running(status.clone()), false, false, false);
        let item = |n: usize| Entry::Item {
            action: Action::Quick(format!("0000000{n}")),
            label: format!("Switch {n}"),
            enabled: true,
        };
        assert_eq!(menu[2..5], [item(1), item(2), Entry::Separator]);
        assert!(matches!(&menu[5], Entry::Submenu { label, .. } if label == "Devices"));
        status.quick = (1..=5).map(quick).collect();
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert_eq!(submenu(&menu, "Quick switches").len(), 5);
    }

    #[test]
    fn a_click_steals_after_a_question_and_only_where_it_works() {
        let mut status = Status::demo();
        let menu = build(&ServiceState::Running(status.clone()), false, false, false);
        let pad = "28:CD:C1:00:00:A1";
        assert_eq!(
            submenu(&menu, "Devices")[0],
            Entry::Item {
                action: Action::Steal(pad.to_owned()),
                label: "Xbox Wireless Controller: connected through Node A, plays on DESK-PC…"
                    .to_owned(),
                enabled: true,
            }
        );
        assert_eq!(
            steal_question(&status, pad).as_deref(),
            Some("Play Xbox Wireless Controller on this PC?\n\nIt plays on DESK-PC now.")
        );
        // On a client, only where it plays.
        status.devices[0].can_steal = false;
        assert_eq!(steal_question(&status, pad), None);
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert_eq!(
            info(submenu(&menu, "Devices"))[0],
            "Xbox Wireless Controller: connected through Node A, plays on DESK-PC"
        );
    }

    #[test]
    fn summary_covers_every_state() {
        let mut status = Status::demo();
        assert_eq!(
            summary(&ServiceState::Running(status.clone()), false),
            "Blueteeth: 2 devices connected"
        );
        status.devices.truncate(1);
        assert_eq!(
            summary(&ServiceState::Running(status.clone()), false),
            "Blueteeth: 1 device connected"
        );
        status.devices.clear();
        assert_eq!(
            summary(&ServiceState::Running(status.clone()), false),
            "Blueteeth: no devices connected"
        );
        status.nodes.clear();
        assert_eq!(
            summary(&ServiceState::Running(status), false),
            "Blueteeth: no node connected"
        );
        assert_eq!(
            summary(&ServiceState::Unreachable, false),
            "Blueteeth: the service isn't running"
        );
        assert!(summary(&ServiceState::Checking, true).ends_with("(demo data)"));
    }

    #[test]
    fn running_menu_lists_devices_and_nodes() {
        let menu = build(&ServiceState::Running(Status::demo()), false, false, false);
        assert_eq!(
            info(submenu(&menu, "Devices")),
            [
                "MX Master 3: connected through Node A",
                "TH80 keyboard: asleep",
            ]
        );
        assert_eq!(
            info(submenu(&menu, "Nodes")),
            ["Node A: connected, 2 devices", "Node B: offline"]
        );
        assert!(enabled(&menu, Action::Open));
        assert!(enabled(&menu, Action::AddDevice));
    }

    #[test]
    fn an_ampersand_in_a_name_is_shown_and_not_underlined() {
        let mut status = Status::demo();
        status.devices.truncate(1);
        status.devices[0].name = "Tom & Jo".to_owned();
        status.devices[0].plays_on = Some("A&B".to_owned());
        status.nodes[0].name = "R&D".to_owned();
        status.quick = vec![Quick {
            id: "0000000a".to_owned(),
            name: "Sofa & desk".to_owned(),
        }];
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert!(matches!(&menu[2], Entry::Item { label, .. } if label == "Sofa && desk"));
        assert!(matches!(
            &submenu(&menu, "Devices")[0],
            Entry::Item { label, .. }
                if label == "Tom && Jo: connected through R&&D, plays on A&&B…"
        ));
        assert_eq!(
            info(submenu(&menu, "Nodes"))[0],
            "R&&D: connected, 1 device"
        );
    }

    #[test]
    fn a_client_cannot_add_devices() {
        let status = Status {
            role: Some("client".to_owned()),
            ..Status::demo()
        };
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert!(menu.contains(&Entry::Item {
            action: Action::AddDevice,
            label: "Add device… (do it on a server)".to_owned(),
            enabled: false,
        }));
        assert!(enabled(&menu, Action::Open));
    }

    #[test]
    fn empty_lists_say_so() {
        let status = Status {
            nodes: vec![Node {
                serial: "S".to_owned(),
                name: "Den".to_owned(),
                plugged_in: true,
            }],
            devices: vec![],
            playing: None,
            quick: Vec::new(),
            ..Status::default()
        };
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert_eq!(info(submenu(&menu, "Devices")), ["No devices paired yet"]);
        assert_eq!(
            info(submenu(&menu, "Nodes")),
            ["Den: connected, no devices"]
        );
    }

    #[test]
    fn unknown_node_falls_back_to_its_serial() {
        let status = Status {
            nodes: vec![],
            devices: vec![Device {
                address: String::new(),
                name: "Pad".to_owned(),
                node: Some("S9".to_owned()),
                plays_on: None,
                can_steal: false,
            }],
            playing: None,
            quick: Vec::new(),
            ..Status::default()
        };
        let menu = build(&ServiceState::Running(status), false, false, false);
        assert_eq!(
            info(submenu(&menu, "Devices")),
            ["Pad: connected through S9"]
        );
    }

    #[test]
    fn unreachable_keeps_items_in_place_and_says_why() {
        let running = build(&ServiceState::Running(Status::demo()), true, false, false);
        let down = build(&ServiceState::Unreachable, true, false, false);
        assert_eq!(running.len(), down.len());
        assert!(!enabled(&down, Action::Open));
        assert!(down.contains(&Entry::Item {
            action: Action::Open,
            label: "Open Blueteeth (service not running)".to_owned(),
            enabled: false,
        }));
        // Quit and the autostart tick always work.
        assert!(enabled(&down, Action::Quit));
        assert!(down.contains(&Entry::Check {
            action: Action::ToggleAutostart,
            label: "Start tray icon at sign-in".to_owned(),
            checked: true,
            enabled: true,
        }));
    }

    #[test]
    fn playing_here_is_ticked_when_off_and_greyed_out_when_fixed() {
        let line = |change: &dyn Fn(&mut Status)| {
            let mut status = Status::demo();
            change(&mut status);
            let menu = build(&ServiceState::Running(status), false, false, false);
            menu.into_iter()
                .find_map(|e| match e {
                    Entry::Check {
                        action: Action::TogglePlaying,
                        label,
                        checked,
                        enabled,
                    } => Some((label, checked, enabled)),
                    _ => None,
                })
                .unwrap()
        };
        let name = "Disable playing on this PC".to_owned();
        assert_eq!(line(&|_| ()), (name.clone(), false, true));
        let off = line(&|s| s.playing.as_mut().unwrap().disabled = true);
        assert_eq!(off, (name.clone(), true, true));
        let fixed = line(&|s| s.playing.as_mut().unwrap().fixed = Some("why".to_owned()));
        assert_eq!(fixed, (format!("{name} (why)"), false, false));
        assert!(!line(&|s| s.playing = None).2);
        assert_eq!(Action::from_id("playing"), Some(Action::TogglePlaying));
    }

    #[test]
    fn the_service_menu_offers_what_fits_and_only_with_the_service() {
        let without = build(&ServiceState::Unreachable, false, false, false);
        assert!(
            !without
                .iter()
                .any(|e| matches!(e, Entry::Submenu { label, .. } if label == "Service"))
        );
        let down = build(&ServiceState::Unreachable, false, false, true);
        let items = submenu(&down, "Service");
        assert!(enabled(items, Action::StartService));
        assert!(!enabled(items, Action::StopService));
        assert!(!enabled(items, Action::RestartService));
        let up = build(&ServiceState::Running(Status::demo()), false, false, true);
        let items = submenu(&up, "Service");
        assert!(!enabled(items, Action::StartService));
        assert!(enabled(items, Action::StopService));
        assert!(enabled(items, Action::RestartService));
    }
}
