//! Keys that always go to one place (docs/quick-switching.md):
//!
//! - `POST /api/v1/sent-keys` adds one (the body as the settings keep it,
//!   [`SentKeys`](crate::sent_keys::SentKeys); answers `{"id"}`), `PATCH` and
//!   `DELETE /api/v1/sent-keys/<id>` change and remove it, and `POST …/<id>/run`
//!   presses its keys once.
//! - **Only an admin sets them up** (`super::lan`): keys on another PC could
//!   type commands there. Anyone who may move devices may press them.
//! - A node's thread watches the device's buttons as it does for quick
//!   switches ([`super::quick`]) and says so to [`Shared::keys_said`]. That
//!   goes to the computer that is the place, or reaches the TV box:
//!   `{"t": "keys", "to", "id", "device", "say"}`, through a server if the two
//!   aren't linked. Which keys those are, the one at the other end looks up
//!   in its own settings.
//! - A phone that is a TV's remote ([`super::guests`]) presses its buttons the
//!   same way: `id` is then `remote:<TV box>:<button>`, one of
//!   [`PHONE_REMOTE`](crate::tv::PHONE_REMOTE), and nothing else can be asked for.
//! - **Nothing sticks:** what is held is said again every [`AGAIN`], and let go
//!   of [`SILENT`] after it was last said.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::{debug, info};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::settings::Config;
use super::Shared;
use crate::extra_keys::ExtraKeys;
use crate::quick_switch::{Combination, Held};
use crate::sent_keys::MAX_SENT_KEYS;
use crate::touchpad::MouseMove;
use crate::traits::Traits;
use crate::tv::{Holding, Playing, PHONE_REMOTE};
use crate::tvs::{tv_choice, tv_of};

// =============================================================================
// Constants
// =============================================================================

/// What is held is said again this often…
pub const AGAIN: Duration = Duration::from_millis(300);
/// …and let go of when it hasn't been for this long.
const SILENT: Duration = Duration::from_millis(1200);
/// Before the id of such a combination, among those of quick switches.
const MARK: &str = "keys:";
/// Before the TV box and the button of a phone that is its remote.
const REMOTE: &str = "remote:";
/// Where [`Shared::run_sent_keys`] presses them: no device's address.
const WINDOW: &str = "window";

// =============================================================================
// Types
// =============================================================================

/// What the device's side says of the buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Say {
    /// They went down.
    Down,
    /// They still are.
    Still,
    /// They were let go.
    Up,
    /// Pressed once.
    Tap,
}

/// What is pressed here, by id and device.
#[derive(Default)]
pub struct SentTools {
    held: Mutex<HashMap<(String, String), Holds>>,
    /// The virtual keyboard it's pressed on.
    keys: ExtraKeys,
}

struct Holds {
    keys: Held,
    /// On a TV box; otherwise on this computer.
    tv: Option<Playing>,
    said: Instant,
}

// =============================================================================
// Helpers
// =============================================================================

impl Say {
    fn word(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Still => "still",
            Self::Up => "up",
            Self::Tap => "tap",
        }
    }

    fn of(word: &str) -> Option<Self> {
        [Self::Down, Self::Still, Self::Up, Self::Tap]
            .into_iter()
            .find(|say| say.word() == word)
    }
}

impl SentTools {
    fn held(&self) -> MutexGuard<'_, HashMap<(String, String), Holds>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Presses on this computer's keyboard what is held there.
    fn press(&self, held: &HashMap<(String, String), Holds>) {
        let here = held.values().filter(|h| h.tv.is_none());
        self.keys
            .hold(&here.flat_map(|h| h.keys.iter().copied()).collect());
    }
}

/// A phone's button as an id of [`Shared::keys_said`].
#[must_use]
pub fn remote_id(tv: &str, button: &str) -> String {
    format!("{REMOTE}{tv}:{button}")
}

/// The keys of `id`, and where they go.
fn keys_of(config: &Config, id: &str) -> Option<(Held, String)> {
    if let Some(remote) = id.strip_prefix(REMOTE) {
        let (tv, name) = remote.split_once(':')?;
        let (_, button) = PHONE_REMOTE.iter().find(|(known, _)| *known == name)?;
        let known = config.tvs.contains_key(tv);
        return known.then(|| (Held::from([*button]), tv_choice(tv)));
    }
    let one = config.sent_keys.get(id)?;
    one.complete().then(|| (one.pressed(), one.place.clone()))
}

fn no_such() -> Refused {
    refused(404, "There's no such button")
}

// =============================================================================
// Public API: the window
// =============================================================================

impl Shared {
    /// The sent keys, as the state lists them.
    pub(super) fn sent_keys_json(&self) -> Value {
        let config = self.config();
        let all = config.sent_keys.iter();
        all.map(|(id, one)| {
            let mut value = serde_json::to_value(one).unwrap_or_default();
            value["id"] = json!(id);
            value["complete"] = json!(one.complete());
            value
        })
        .collect()
    }

    /// `POST /api/v1/sent-keys`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are
    /// [`MAX_SENT_KEYS`], 500 if it can't be saved.
    pub fn add_sent_keys(&self, body: &Value) -> Result<Value, Refused> {
        if self.config().sent_keys.len() >= MAX_SENT_KEYS {
            let why = format!("There can be {MAX_SENT_KEYS} of these. Remove one first.");
            return Err(refused(409, why));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_sent_keys(&id, body))?;
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/sent-keys/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_sent_keys`].
    pub fn patch_sent_keys(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().sent_keys.contains_key(id) {
            return Err(no_such());
        }
        self.edit_settings(|c| c.patch_sent_keys(id, body))?;
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/sent-keys/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_sent_keys(&self, id: &str) -> Result<Value, Refused> {
        let removed = self.edit_settings(|c| Ok(c.sent_keys.remove(id).is_some()))?;
        if !removed.value {
            return Err(no_such());
        }
        self.presentation_changed();
        Ok(json!({}))
    }

    /// `POST /api/v1/sent-keys/<id>/run`: presses its keys once.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 409 if its place isn't there.
    pub fn run_sent_keys(&self, id: &str) -> Result<Value, Refused> {
        if !self.config().sent_keys.contains_key(id) {
            return Err(no_such());
        }
        if !self.keys_said(id, WINDOW, Say::Tap) {
            return Err(refused(409, "That PC or TV box isn't there now"));
        }
        Ok(json!({}))
    }
}

// =============================================================================
// Public API: pressing
// =============================================================================

impl Shared {
    /// What to watch the device at `address` for, as
    /// [`Self::quick_wanted`] has it.
    pub(super) fn sent_wanted(&self, address: &str, traits: &Traits) -> Vec<Combination> {
        let config = self.config();
        let all = config.sent_keys.iter();
        all.filter(|(_, one)| one.pressed_on(address, traits) && one.complete())
            .map(|(id, one)| Combination {
                id: format!("{MARK}{id}"),
                buttons: one.held(),
                hold: Duration::from_millis(one.hold_ms.into()),
                follows: one.hold_ms == 0,
                keeps: one.keeps(),
            })
            .collect()
    }

    /// The id of the sent keys that combination `id` is, if it is.
    #[must_use]
    pub fn sent_id(id: &str) -> Option<&str> {
        id.strip_prefix(MARK)
    }

    /// Whether the keys of `id` are held as long as its buttons are.
    #[must_use]
    pub fn sent_follows(&self, id: &str) -> bool {
        let config = self.config();
        config.sent_keys.get(id).is_some_and(|one| one.hold_ms == 0)
    }

    /// The buttons of `id` on the device at `address`, which is read here: to
    /// where they go. Whether that is there. Never waits.
    pub fn keys_said(&self, id: &str, address: &str, say: Say) -> bool {
        let own = self.computers().own_id();
        let to = {
            let config = self.config();
            let Some((_, place)) = keys_of(&config, id) else {
                return false;
            };
            let tv = tv_of(&place);
            match tv.map(|tv| {
                config
                    .tvs
                    .get(tv)
                    .cloned()
                    .map(|found| (tv.to_owned(), found))
            }) {
                None => Some(place.clone()),
                Some(None) => None,
                Some(Some((tv_id, tv))) => {
                    drop(config);
                    Some(self.tv_server(&tv_id, &tv).unwrap_or_else(|| own.clone()))
                }
            }
        };
        let Some(to) = to else {
            return false; // the box was removed
        };
        let there = if to == own {
            self.keys_here(id, address, say)
        } else {
            let (id, device, say) = (id, address, say.word());
            let body = json!({"t": "keys", "to": to, "id": id, "device": device, "say": say});
            self.computers().send_keys(&to, &body)
        };
        if !there && say != Say::Still {
            debug!("keys {id}: where they go isn't there");
        }
        there
    }

    /// Another member says [`Self::keys_said`] for here.
    pub fn keys_asked(&self, body: &Value) {
        let text = |key: &str| body[key].as_str().unwrap_or_default();
        if let Some(say) = Say::of(text("say")) {
            self.keys_here(text("id"), text("device"), say);
        }
    }

    /// Takes what the other members of the cluster say.
    pub fn take_sent_keys(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.computers().set_keys(Arc::new(move |body| {
            if let Some(shared) = weak.upgrade() {
                shared.keys_asked(body);
            }
        }));
    }

    fn keys_here(&self, id: &str, address: &str, say: Say) -> bool {
        let holder = (id.to_owned(), address.to_owned());
        let mut held = self.sent.held();
        if matches!(say, Say::Up) {
            held.remove(&holder);
            self.sent.press(&held);
            return true;
        }
        if let Some(holds) = held.get_mut(&holder) {
            holds.said = Instant::now();
            return true;
        }
        if say == Say::Still {
            return true; // let go of already: not pressed anew
        }
        let (keys, tv) = {
            let config = self.config();
            let Some((keys, place)) = keys_of(&config, id) else {
                return false;
            };
            (keys, tv_of(&place).map(str::to_owned))
        };
        let tv = tv.map(|tv| {
            let playing = self.tvs().play(&tv, &format!("{MARK}{id}:{address}"));
            let holding = Holding {
                keys: keys.clone(),
                ..Holding::default()
            };
            playing.hold(holding, MouseMove::default());
            playing
        });
        let said = Instant::now();
        held.insert(holder.clone(), Holds { keys, tv, said });
        self.sent.press(&held);
        if say == Say::Tap {
            held.remove(&holder);
            self.sent.press(&held);
        }
        true
    }

    /// Lets go of what hasn't been said for a while.
    pub fn sent_keys_tick(&self, now: Instant) {
        let mut held = self.sent.held();
        let before = held.len();
        held.retain(|_, h| now.saturating_duration_since(h.said) < SILENT);
        if held.len() != before {
            info!("keys from another device: nothing said for a while, let go");
            self.sent.press(&held);
        }
    }

    /// The keyboard they're pressed on here, and whether anything is.
    #[must_use]
    pub fn extra_keys(&self) -> (&ExtraKeys, bool) {
        let own = self.computers().own_id();
        let wanted = self
            .config()
            .sent_keys
            .values()
            .any(|one| one.place == own && one.complete());
        (&self.sent.keys, wanted)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::quick_switch::Button;
    use crate::tv::Takes;
    use crate::tv::Way;

    #[test]
    fn a_button_is_held_on_the_box_while_it_is_said_to_be() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        let tv =
            json!({ "name": "TV", "host": "192.0.2.1", "server": shared.computers().own_id() });
        let tv = serde_json::from_value(tv).unwrap();
        shared
            .edit_settings(|c| {
                c.tvs.insert("0a0b0c0d".into(), tv);
                Ok(())
            })
            .unwrap();
        let (tx, keys) = mpsc::channel();
        shared
            .tvs()
            .reach("0a0b0c0d", Some(Way::Network(1, tx)), Takes::Remote);
        let pause = json!({ "name": "Pause", "device_match": "type:controller",
            "buttons": ["pad:LB", "pad:RB"], "keys": ["media:00CD"], "place": "tv:0a0b0c0d" });
        let id = shared.add_sent_keys(&pause).unwrap()["id"].clone();
        let id = id.as_str().unwrap();
        let last = || keys.try_iter().last();
        let pressed = Held::from([Button::Media(0xCD)]);

        let _ = last();
        assert!(shared.keys_said(id, "A", Say::Still));
        assert_eq!(last(), None, "only once it goes down");
        shared.keys_said(id, "A", Say::Down);
        assert_eq!(last().as_ref(), Some(&pressed));
        shared.keys_said(id, "A", Say::Up);
        assert_eq!(last(), Some(Held::new()));
        shared.keys_said(id, "A", Say::Down);
        shared.sent_keys_tick(Instant::now());
        assert_eq!(last().as_ref(), Some(&pressed));
        shared.sent_keys_tick(Instant::now() + SILENT);
        assert_eq!(last(), Some(Held::new()), "nobody said it still is");
        shared.run_sent_keys(id).unwrap();
        let said: Vec<Held> = keys.try_iter().collect();
        assert_eq!(said, [pressed, Held::new()]);

        shared.remove_sent_keys(id).unwrap();
        assert!(!shared.keys_said(id, "A", Say::Down));

        // A phone that is the box's remote.
        let volume = remote_id("0a0b0c0d", "VolumeUp");
        assert!(shared.keys_said(&volume, "phone", Say::Down));
        assert_eq!(last(), Some(Held::from([Button::Media(0xE9)])));
        shared.keys_said(&volume, "phone", Say::Up);
        assert_eq!(last(), Some(Held::new()));
        for none in [
            remote_id("0a0b0c0e", "VolumeUp"),
            remote_id("0a0b0c0d", "key:04"),
            "remote:".into(),
        ] {
            assert!(!shared.keys_said(&none, "phone", Say::Down));
        }
    }
}
