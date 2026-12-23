//! Where and when each node was last connected, kept in the cluster's
//! known-node item `nodes/<serial>` (`docs/clustering.md`, Known nodes):
//!
//! ```text
//! nodes/2307530000006681 = {"since": 1766500000000,
//!     "last": {"at": 1766500300000, "server": "RC0000000000A1B2",
//!              "link": "wifi", "where": "192.168.1.60:51234"}}
//! ```
//!
//! `at` is Unix ms, `server` the id of the server that held the node, `link`
//! `usb`, `wifi` or `adapter` (this PC's own Bluetooth adapter) and `where`
//! the address and port of a Wi-Fi node, the port of a serial node, or `USB`.
//! Servers that don't know `last` keep it when they pass the item on, and an
//! item without it is a node seen before it existed.
//!
//! Every write is saved and sent to every server, so a node is written when
//! it connects, when it stops, and while it stays connected only every
//! [`REFRESH`] (a server that loses power still leaves a recent time).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

// =============================================================================
// Constants
// =============================================================================

/// The key of the object in the item.
pub const LAST: &str = "last";
/// How often a node that stays connected is written again.
pub const REFRESH: Duration = Duration::from_secs(10 * 60);
/// The longest `where` kept (an address and port is about 21).
const WHERE_MAX: usize = 64;
/// The links `last` can name.
const LINKS: [&str; 3] = ["usb", "wifi", "adapter"];

// =============================================================================
// Types
// =============================================================================

/// How a node is connected here: the link and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Via {
    /// `usb`, `wifi` or `adapter`.
    pub link: String,
    /// A Wi-Fi node's `ip:port`, a serial node's port, or `USB`.
    pub place: Option<String>,
}

impl Via {
    /// `link` (a name not in [`LINKS`] counts as `usb`) at `place`, if any.
    #[must_use]
    pub fn new(link: &str, place: Option<&str>) -> Self {
        let link = if LINKS.contains(&link) { link } else { "usb" };
        Self {
            link: link.to_owned(),
            place: place
                .map(|p| p.chars().take(WHERE_MAX).collect::<String>())
                .filter(|p| !p.is_empty()),
        }
    }

    /// The `via` of a node in a status or the window's state: `link` and
    /// `where` of its `via` object, else its `link`.
    #[must_use]
    pub fn of_node(node: &Value) -> Self {
        let via = &node["via"];
        let link = via["link"].as_str().or_else(|| node["link"].as_str());
        Self::new(link.unwrap_or("usb"), via["where"].as_str())
    }
}

/// What `last` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Last {
    /// When, Unix ms.
    pub at: u64,
    /// The server that held the node, by id.
    pub server: String,
    /// How it was connected.
    pub via: Via,
}

impl Last {
    /// The `last` of a known-node item; `None` if it has none (from before
    /// it existed or from an older server) or isn't fit to show.
    #[must_use]
    pub fn of_item(item: &Value) -> Option<Self> {
        let last = item.get(LAST)?;
        let server = last.get("server")?.as_str()?;
        if server.is_empty() {
            return None;
        }
        Some(Self {
            at: last.get("at")?.as_u64()?,
            server: server.to_owned(),
            via: Via::new(
                last.get("link")?.as_str()?,
                last.get("where").and_then(Value::as_str),
            ),
        })
    }

    /// The object for the item.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut last = json!({
            "at": self.at, "server": self.server, "link": self.via.link,
        });
        if let Some(place) = &self.via.place {
            last["where"] = json!(place);
        }
        last
    }
}

/// `item` (a known node's, if there is one) with `last` set: the rest of
/// it, fields this version doesn't know included, stays.
#[must_use]
pub fn with_last(item: Option<&Value>, last: &Last) -> Value {
    let mut item = match item {
        Some(item) if item.is_object() => item.clone(),
        _ => json!({ "since": last.at }),
    };
    item[LAST] = last.to_value();
    item
}

/// One write the recorder asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    /// The node.
    pub serial: String,
    /// How it is, or was, connected.
    pub via: Via,
    /// It's connected now; else it just stopped (the item must be there).
    pub connected: bool,
}

/// What this server last wrote for each node it holds, so it writes again
/// only when a node connects, changes how it's connected, stops, or has
/// stayed connected for [`REFRESH`].
#[derive(Debug, Default)]
pub struct Recorder {
    held: BTreeMap<String, (Via, Instant)>,
}

impl Recorder {
    /// The writes for the nodes connected here now (`here`) at `now`.
    pub fn tick(&mut self, now: Instant, here: &BTreeMap<String, Via>) -> Vec<Write> {
        let mut writes = Vec::new();
        let gone: Vec<String> = self
            .held
            .keys()
            .filter(|serial| !here.contains_key(*serial))
            .cloned()
            .collect();
        for serial in gone {
            if let Some((via, _)) = self.held.remove(&serial) {
                writes.push(Write {
                    serial,
                    via,
                    connected: false,
                });
            }
        }
        for (serial, via) in here {
            let due = self.held.get(serial).is_none_or(|(held, at)| {
                held != via || now.saturating_duration_since(*at) >= REFRESH
            });
            if due {
                self.held.insert(serial.clone(), (via.clone(), now));
                writes.push(Write {
                    serial: serial.clone(),
                    via: via.clone(),
                    connected: true,
                });
            }
        }
        writes
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const NODE: &str = "2307530000006681";

    fn wifi() -> Via {
        Via::new("wifi", Some("192.168.1.60:51234"))
    }

    fn here(via: &Via) -> BTreeMap<String, Via> {
        BTreeMap::from([(NODE.to_owned(), via.clone())])
    }

    #[test]
    fn a_node_is_written_when_it_connects_and_when_it_stops() {
        let (mut recorder, start) = (Recorder::default(), Instant::now());
        let writes = recorder.tick(start, &here(&wifi()));
        assert_eq!(
            writes,
            [Write {
                serial: NODE.into(),
                via: wifi(),
                connected: true
            }]
        );
        let stopped = recorder.tick(start + Duration::from_secs(2), &BTreeMap::new());
        assert_eq!(stopped.len(), 1);
        assert!(!stopped[0].connected);
        assert_eq!(stopped[0].via, wifi(), "it keeps how it was connected");
        assert!(recorder.tick(start, &BTreeMap::new()).is_empty(), "once");
    }

    #[test]
    fn a_node_that_stays_connected_is_written_every_ten_minutes_and_no_oftener() {
        let (mut recorder, start) = (Recorder::default(), Instant::now());
        assert_eq!(recorder.tick(start, &here(&wifi())).len(), 1);
        for secs in [2, 60, 599] {
            let at = start + Duration::from_secs(secs);
            assert!(recorder.tick(at, &here(&wifi())).is_empty(), "{secs} s");
        }
        let at = start + REFRESH;
        assert_eq!(recorder.tick(at, &here(&wifi())).len(), 1);
        let again = at + Duration::from_secs(599);
        assert!(recorder.tick(again, &here(&wifi())).is_empty());
    }

    #[test]
    fn a_node_that_moves_to_another_link_is_written_at_once() {
        let (mut recorder, start) = (Recorder::default(), Instant::now());
        recorder.tick(start, &here(&wifi()));
        let usb = Via::new("usb", Some("COM9"));
        let writes = recorder.tick(start + Duration::from_secs(2), &here(&usb));
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].via, usb);
    }

    #[test]
    fn last_goes_into_the_item_and_comes_back_out() {
        let last = Last {
            at: 1_766_500_300_000,
            server: "RC0000000000A1B2".into(),
            via: wifi(),
        };
        let item = with_last(None, &last);
        assert_eq!(item["since"], 1_766_500_300_000_u64);
        assert_eq!(item["last"]["where"], "192.168.1.60:51234");
        assert_eq!(Last::of_item(&item), Some(last.clone()));
        // The rest of an item stays, fields from newer servers too.
        let held = json!({"since": 5, "colour": "red", "last": {"at": 1}});
        let next = with_last(Some(&held), &last);
        assert_eq!(next["since"], 5);
        assert_eq!(next["colour"], "red");
        assert_eq!(next["last"], last.to_value());
    }

    #[test]
    fn an_item_without_last_or_with_a_bad_one_has_none() {
        assert_eq!(Last::of_item(&json!({"since": 1})), None);
        for bad in [
            json!({"last": "now"}),
            json!({"last": {"at": "x", "server": "S", "link": "usb"}}),
            json!({"last": {"at": 1, "server": "", "link": "usb"}}),
            json!({"last": {"at": 1, "link": "usb"}}),
        ] {
            assert_eq!(Last::of_item(&bad), None, "{bad}");
        }
        // No `where` (an adapter), a link this version doesn't know, a long one.
        let item = json!({"last": {"at": 1, "server": "S", "link": "carrier pigeon",
                                   "where": "x".repeat(500)}});
        let last = Last::of_item(&item).unwrap();
        assert_eq!(last.via.link, "usb");
        assert_eq!(last.via.place.map(|p| p.len()), Some(WHERE_MAX));
        let adapter = Via::new("adapter", None);
        assert_eq!(
            Last::to_value(&Last {
                at: 1,
                server: "S".into(),
                via: adapter
            })["link"],
            "adapter"
        );
    }

    #[test]
    fn a_node_in_a_status_gives_its_via() {
        let node = json!({"serial": NODE, "link": "wifi",
                          "via": {"link": "wifi", "where": "192.168.1.60:51234"}});
        assert_eq!(Via::of_node(&node), wifi());
        assert_eq!(Via::of_node(&json!({"link": "wifi"})).place, None);
        assert_eq!(Via::of_node(&json!({})).link, "usb");
    }
}
