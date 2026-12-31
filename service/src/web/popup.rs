//! The pop-up of a quick switch (docs/quick-switching.md, "Pop-up"): a small
//! list of the computers, with the one the devices went to lit, drawn by each
//! computer's tray icon.
//!
//! The server that moved the devices tells the computers that should show it
//! (`{"t": "popup"}`, `Computers::tell_popup`), and each one's tray waits for
//! it with `GET /api/v1/popup?after=<n>`: answered at once when there is a
//! newer one than `n`, else after [`WAIT`]. Without `after` it only says
//! which was the last.
//!
//! The same line asks the tray to open a folder ([`Shared::open_folder`]): the
//! service has no desktop to open one on; and the same for an address in the
//! default browser ([`Shared::open_address`]).

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::plays;
use super::settings::{PopupSettings, QuickSwitch};
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// How long a tray's question is held.
const WAIT: Duration = Duration::from_secs(20);
/// One older than this isn't shown any more, such as to a tray that has just
/// started.
const FRESH: Duration = Duration::from_secs(2);
/// A tray that asked within this is still there.
const THERE: Duration = Duration::from_secs(30);
/// The most computers listed.
const MAX_LISTED: usize = 16;
/// The longest name shown, in characters.
const MAX_NAME: usize = 40;

// =============================================================================
// Types
// =============================================================================

/// The last pop-up for this computer's tray.
#[derive(Debug, Default)]
pub struct Popups {
    last: Mutex<Last>,
    came: Condvar,
}

#[derive(Debug, Default)]
struct Last {
    number: u64,
    /// When, what it is in the answer (`popup`, `folder` or `address`), and it.
    shown: Option<(Instant, &'static str, Value)>,
    /// When a tray last asked.
    asked: Option<Instant>,
}

// =============================================================================
// Helpers
// =============================================================================

fn clip(text: &Value) -> String {
    let text = text.as_str().unwrap_or_default();
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect()
}

/// A pop-up as another computer sent it, with only what one has.
fn checked(popup: &Value) -> Value {
    let computers: Vec<Value> = plays::list(&popup["computers"])
        .iter()
        .take(MAX_LISTED)
        .map(|c| json!({ "name": clip(&c["name"]), "on": c["on"] == true }))
        .collect();
    json!({
        "title": clip(&popup["title"]),
        "corner": clip(&popup["corner"]),
        "computers": computers,
    })
}

/// The computers that show the pop-up of a switch from `from` to `to`: those
/// of `online` (which play devices) the settings choose.
fn shown_on<'a>(set: &PopupSettings, online: &[&'a str], from: &str, to: &str) -> Vec<&'a str> {
    let chosen = |id: &str| match set.show_on.as_str() {
        "all" => true,
        "ends" => id == from || id == to,
        "from" => id == from,
        "to" => id == to,
        "list" => set.computers.iter().any(|c| c == id),
        _ => false,
    };
    online.iter().copied().filter(|id| chosen(id)).collect()
}

impl Popups {
    fn put(&self, popup: Value) {
        self.say("popup", popup);
    }

    fn say(&self, what: &'static str, value: Value) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.number += 1;
        last.shown = Some((Instant::now(), what, value));
        drop(last);
        self.came.notify_all();
    }

    /// `{"n", "popup"}`, or `folder` or `address` too: the last one after number `after`, waited for up to
    /// `wait`. Any other number, such as one from before the service
    /// restarted, only gets the number there is.
    fn after(&self, after: Option<u64>, wait: Duration) -> Value {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.asked = Some(Instant::now());
        let Some(after) = after.filter(|n| *n <= last.number) else {
            return json!({ "n": last.number, "popup": null });
        };
        let (last, _) = self
            .came
            .wait_timeout_while(last, wait, |l| l.number == after)
            .unwrap_or_else(PoisonError::into_inner);
        let mut answer = json!({ "n": last.number, "popup": null });
        let new = last.shown.as_ref();
        if let Some((_, what, value)) =
            new.filter(|(at, ..)| last.number != after && at.elapsed() < FRESH)
        {
            answer[*what] = value.clone();
        }
        answer
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `GET /api/v1/popup`, from this computer's tray.
    #[must_use]
    pub fn popup_after(&self, after: Option<u64>) -> Value {
        self.popups.after(after, WAIT)
    }

    /// Has this computer's tray open `folder`; `false` if there is none.
    pub fn open_folder(&self, folder: &str) -> bool {
        self.have_tray_open("folder", folder)
    }

    /// Has this computer's tray open the `https://` `address` in the default
    /// browser; `false` if there is none.
    pub fn open_address(&self, address: &str) -> bool {
        self.have_tray_open("address", address)
    }

    fn have_tray_open(&self, what: &'static str, value: &str) -> bool {
        let asked = {
            let last = self.popups.last.lock();
            last.unwrap_or_else(PoisonError::into_inner).asked
        };
        let there = asked.is_some_and(|at| at.elapsed() < THERE);
        if there {
            self.popups.say(what, value.into());
        }
        there
    }

    /// Shows the pop-up of quick switch `switch`, whose devices went from
    /// `from` to `to`, on the computers the settings choose. `order`: those
    /// it goes through, by id; `members`: the cluster's.
    pub(super) fn show_popup(
        &self,
        switch: &QuickSwitch,
        members: &[Value],
        order: &[String],
        from: &str,
        to: &str,
    ) {
        let set = self.config().settings.quick_popup.clone();
        let online: Vec<&str> = members
            .iter()
            .filter(|m| m["plays_devices"] != false)
            .filter(|m| matches!(m["state"].as_str(), Some("this" | "connected")))
            .filter_map(|m| m["id"].as_str())
            .collect();
        let name = |id: &str| members.iter().find(|m| m["id"] == id).map(|m| &m["name"]);
        let computers: Vec<Value> = order
            .iter()
            .filter(|id| online.contains(&id.as_str()))
            .filter_map(|id| Some(json!({ "name": name(id)?, "on": id == to })))
            .collect();
        let popup = checked(&json!({
            "title": switch.name, "corner": set.corner, "computers": computers,
        }));
        let own = self.computers().own_id();
        for id in shown_on(&set, &online, from, to) {
            if id == own {
                self.popups.put(popup.clone());
            } else {
                self.computers().tell_popup(id, &popup);
            }
        }
    }

    /// Takes the pop-ups other servers of the cluster send here.
    pub fn take_popups(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.computers().set_popup(Arc::new(move |popup| {
            if let Some(shared) = weak.upgrade() {
                shared.popups.put(checked(popup));
            }
        }));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn it_shows_where_the_settings_say() {
        let online = ["A", "B", "C"];
        let on = |show_on: &str, computers: &[&str]| {
            let set = PopupSettings {
                show_on: show_on.into(),
                computers: computers.iter().map(|c| (*c).to_owned()).collect(),
                ..PopupSettings::default()
            };
            shown_on(&set, &online, "A", "B").concat()
        };
        assert_eq!(on("all", &[]), "ABC");
        assert_eq!(on("ends", &[]), "AB");
        assert_eq!(on("from", &[]), "A");
        assert_eq!(on("to", &[]), "B");
        assert_eq!(on("list", &["C", "D"]), "C", "D isn't online");
        assert_eq!(on("off", &["C"]), "");
        assert_eq!(PopupSettings::default().show_on, "all");
    }

    #[test]
    fn a_tray_gets_each_once_and_none_from_before_it_asked() {
        let popups = Popups::default();
        popups.put(json!({"title": "old"}));
        let first = popups.after(None, Duration::ZERO);
        assert_eq!(first, json!({"n": 1, "popup": null}));
        assert_eq!(popups.after(Some(1), Duration::ZERO), first, "nothing new");
        popups.put(json!({"title": "new"}));
        let next = popups.after(Some(1), WAIT);
        assert_eq!(next, json!({"n": 2, "popup": {"title": "new"}}));
        popups.say("folder", json!("C:\\web"));
        let folder = json!({"n": 3, "popup": null, "folder": "C:\\web"});
        assert_eq!(popups.after(Some(2), WAIT), folder);
        // The service restarted: its numbers begin again.
        assert_eq!(popups.after(Some(9), WAIT), json!({"n": 3, "popup": null}));
    }

    #[test]
    fn one_that_comes_while_a_tray_waits_is_answered_at_once() {
        let popups = Arc::new(Popups::default());
        let other = popups.clone();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            other.put(json!({"title": "now"}));
        });
        let began = Instant::now();
        assert_eq!(popups.after(Some(0), WAIT)["popup"]["title"], "now");
        assert!(began.elapsed() < Duration::from_secs(5));
        sender.join().unwrap();
    }

    #[test]
    fn what_another_server_sends_is_cut_to_size() {
        let many = vec![json!({"name": "x".repeat(99), "on": 1, "more": 2}); 40];
        let popup = checked(&json!({"title": "a\nb", "computers": many, "else": 1}));
        assert_eq!(popup["title"], "ab");
        assert!(popup.get("else").is_none());
        let computers = popup["computers"].as_array().unwrap();
        assert_eq!(computers.len(), MAX_LISTED);
        assert_eq!(
            computers[0],
            json!({"name": "x".repeat(MAX_NAME), "on": false})
        );
    }
}
