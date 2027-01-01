//! Guests who play from a phone's browser (docs/phone-controller.md).
//!
//! - **Invite.** An operator's window opens one (`POST /api/v1/guests/invite`):
//!   128 random bits in a QR code, valid [`INVITE_VALID`] for up to
//!   [`MAX_GUESTS`] phones. Only that answer holds it. It's in the address'
//!   fragment, which browsers don't send, so no log or proxy sees it.
//! - **Guest.** A phone that joins gets a key of its own, 256 random bits,
//!   kept in memory only: a restart of the service ends it. With it a guest
//!   can press buttons ([`INPUT`]) and leave, and nothing else: it's no
//!   sign-in, and gets no state.
//! - **Keyboard and mouse.** Only if the invite allows them, which only an
//!   admin's can: a keyboard can do anything on the computer.
//! - **Silence.** The page speaks several times a second. After [`LET_GO`]
//!   without a word everything is let go, so a lost phone can't leave a stick
//!   pushed; after [`GONE`] its controller is unplugged.
//!
//! What a guest's controller is on this computer is the service program's
//! ([`PadHost`]).

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::token;
use crate::hex;
use crate::phone_keys::Keys;
use crate::touchpad::MouseMove;
use crate::xbox360::State;

// =============================================================================
// Constants
// =============================================================================

/// Where a guest's page sends what is pressed.
pub const INPUT: &str = "/api/v1/guest/input";
/// Where it joins.
pub const JOIN: &str = "/api/v1/guest/join";
/// Where it leaves.
pub const LEAVE: &str = "/api/v1/guest/leave";

/// How long an invite is open.
pub const INVITE_VALID: Duration = Duration::from_secs(600);
/// Guests at once: as many controllers as most games take.
pub const MAX_GUESTS: usize = 4;
/// A guest this long silent lets go of everything.
pub const LET_GO: Duration = Duration::from_secs(1);
/// A guest this long silent has left.
pub const GONE: Duration = Duration::from_secs(120);
/// A guest stays at most this long.
const AT_MOST: Duration = Duration::from_secs(12 * 3600);
/// How often silence is looked for.
const LOOK: Duration = Duration::from_millis(250);
/// How many steps of keys, and of the mouse, one message may have.
const MOST_STEPS: usize = 32;
/// The longest name, in characters.
const MAX_NAME: usize = 24;

// =============================================================================
// Types
// =============================================================================

/// Plugs guests' controllers into this computer.
pub trait PadHost: Send + Sync {
    /// Whether this computer takes controllers.
    ///
    /// # Errors
    /// Why not, for the window.
    fn ready(&self) -> Result<(), String>;

    /// A new controller for the guest called `name`.
    ///
    /// # Errors
    /// Why there can't be one.
    fn plug_pad(&self, name: &str) -> Result<Box<dyn Pad>, String>;

    /// A keyboard and mouse for the guest called `name`.
    ///
    /// # Errors
    /// Why there can't be one.
    fn plug_keys(&self, name: &str) -> Result<Box<dyn KeysAndMouse>, String>;
}

/// A guest's keyboard and mouse, unplugged when it's dropped.
pub trait KeysAndMouse: Send {
    /// Sends which keys are held.
    fn keys(&self, held: Keys);
    /// Sends how the mouse moved and what is held on it.
    fn mouse(&self, moved: MouseMove);
}

/// A guest's controller, unplugged when it's dropped.
pub trait Pad: Send {
    /// Sends what is held.
    fn send(&self, state: &State);
    /// How strongly it's to rumble now: the strong and the weak motor.
    fn rumble(&self) -> (u8, u8);
    /// The player number the computer gave it.
    fn player(&self) -> Option<u8>;
}

/// What a guest's page sends, several times a second.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    key: String,
    /// What is held on the controller, while the page shows one.
    #[serde(default)]
    pad: Option<PadInput>,
    /// Which keys were held, one after the other: modifiers and keys.
    #[serde(default)]
    keys: Vec<(u8, [u8; 6])>,
    /// What the mouse did, one after the other: buttons, X, Y, wheel.
    #[serde(default)]
    mouse: Vec<(u8, i16, i16, i8)>,
}

/// What is held on a guest's controller.
#[derive(Debug, Deserialize)]
struct PadInput {
    /// [`crate::xbox360::button`] bits.
    buttons: u16,
    /// Left and right trigger.
    triggers: [u8; 2],
    /// Left X, Y, right X, Y; right and up positive.
    sticks: [i16; 4],
}

/// What a phone that joined is told.
#[derive(Debug)]
pub struct Joined {
    /// What it says it's that guest with.
    pub key: String,
    /// Whether it may use a keyboard and mouse.
    pub keyboard: bool,
}

/// An open invite.
struct Invite {
    /// Its public id: windows tell with it whether they show this one.
    id: String,
    code: String,
    opened: Instant,
    /// Guests may use a keyboard and mouse.
    keyboard: bool,
}

struct Guest {
    /// Its public id.
    id: String,
    key: String,
    name: String,
    /// Such as "Safari on iPhone".
    agent: String,
    /// Plugged in when it's first used: a guest who only types is no player.
    pad: Option<Box<dyn Pad>>,
    /// If it may have them.
    keys: Option<Box<dyn KeysAndMouse>>,
    joined: Instant,
    heard: Instant,
    /// Everything has been let go since it was last heard.
    let_go: bool,
}

#[derive(Default)]
struct Inner {
    invite: Option<Invite>,
    guests: Vec<Guest>,
}

/// The guests and the open invite.
#[derive(Default)]
pub struct Guests {
    inner: Mutex<Inner>,
    host: OnceLock<Box<dyn PadHost>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Guests {
    /// Takes guests from now on, with controllers from `host`.
    pub fn start(guests: &Arc<Self>, host: Box<dyn PadHost>) {
        if guests.host.set(host).is_err() {
            return; // already started
        }
        let guests: Weak<Self> = Arc::downgrade(guests);
        let spawned = thread::Builder::new()
            .name("guests".into())
            .spawn(move || loop {
                thread::sleep(LOOK);
                let Some(guests) = guests.upgrade() else {
                    return;
                };
                guests.tidy(Instant::now());
            });
        if let Err(e) = spawned {
            warn!("guests: can't look for silent ones: {e}");
        }
    }

    /// Opens an invite, in place of any before; `keyboard` lets guests type
    /// and use the mouse too. Returns its code and its public id.
    ///
    /// # Errors
    /// 409 if this computer can't take guests; 500 without random numbers.
    pub fn invite(&self, keyboard: bool, now: Instant) -> Result<(String, String), Refused> {
        self.ready()?;
        let (code, id) = (random::<16>()?, random::<8>()?);
        self.inner().invite = Some(Invite {
            id: id.clone(),
            code: code.clone(),
            opened: now,
            keyboard,
        });
        Ok((code, id))
    }

    /// Closes the invite. Who has joined stays.
    pub fn close_invite(&self) {
        self.inner().invite = None;
    }

    /// A phone joins with the invite's `code`.
    ///
    /// # Errors
    /// 403 for a code that isn't the open one, 409 if all places are taken or
    /// this computer takes no controllers.
    pub fn join(
        &self,
        code: &str,
        name: &str,
        agent: String,
        now: Instant,
    ) -> Result<Joined, Refused> {
        let mut inner = self.inner();
        let open = inner.invite.as_ref().filter(|invite| {
            now.saturating_duration_since(invite.opened) < INVITE_VALID
                && token::matches(code, &invite.code)
        });
        let Some(keyboard) = open.map(|invite| invite.keyboard) else {
            return Err(refused(403, "This code has expired. Scan a new one."));
        };
        if inner.guests.len() >= MAX_GUESTS {
            return Err(refused(409, "All guest places are taken"));
        }
        let host = self.ready()?;
        let name = clean(name);
        let name = if name.is_empty() {
            "Guest".into()
        } else {
            name
        };
        let (key, id) = (random::<32>()?, random::<8>()?);
        let keys = keyboard.then(|| host.plug_keys(&name)).transpose();
        let keys = keys.map_err(|why| refused(409, why))?;
        info!("guests: \"{name}\" joined with {agent}");
        inner.guests.push(Guest {
            id,
            key: key.clone(),
            name,
            agent,
            pad: None,
            keys,
            joined: now,
            heard: now,
            let_go: false,
        });
        Ok(Joined { key, keyboard })
    }

    /// A guest's page says what is held. Returns what it shows: how strongly
    /// to rumble, and the player number.
    ///
    /// # Errors
    /// 403 if it's no guest (any more), 409 if its controller can't be
    /// plugged in.
    pub fn input(&self, input: &Input, now: Instant) -> Result<Value, Refused> {
        let mut inner = self.inner();
        let guest = inner
            .guests
            .iter_mut()
            .find(|g| token::matches(&input.key, &g.key))
            .ok_or_else(|| refused(403, "You've left the game. Scan a new code to play."))?;
        guest.heard = now;
        let let_go = std::mem::take(&mut guest.let_go);
        if let Some(keys) = &guest.keys {
            for &(modifiers, held) in input.keys.iter().take(MOST_STEPS) {
                keys.keys(Keys {
                    modifiers,
                    keys: held,
                });
            }
            for &(buttons, x, y, wheel) in input.mouse.iter().take(MOST_STEPS) {
                keys.mouse(MouseMove {
                    x,
                    y,
                    wheel,
                    buttons,
                });
            }
        }
        if let Some(held) = &input.pad {
            let pad = match &mut guest.pad {
                Some(pad) => pad,
                none => {
                    let pad = self.ready()?.plug_pad(&guest.name);
                    none.insert(pad.map_err(|why| refused(409, why))?)
                }
            };
            pad.send(&held.state());
        } else if let Some(pad) = &guest.pad {
            // It shows the keyboard now: the controller's last message may
            // have been lost.
            pad.send(&State::default());
        }
        let pad = guest.pad.as_ref();
        let (strong, weak) = pad.map_or((0, 0), |p| p.rumble());
        let player = pad.and_then(|p| p.player());
        Ok(json!({ "rumble": [strong, weak], "player": player, "let_go": let_go }))
    }

    /// The guest with `key` leaves.
    pub fn leave(&self, key: &str) {
        self.end(|g| token::matches(key, &g.key), "left");
    }

    /// Sends the guest with the public `id` away. Returns whether there was
    /// one.
    pub fn remove(&self, id: &str) -> bool {
        self.end(|g| g.id == id, "was sent away")
    }

    /// For the state: how long the invite is open, and who plays.
    #[must_use]
    pub fn json(&self, now: Instant) -> Value {
        let inner = self.inner();
        let open_s = inner.invite.as_ref().and_then(|invite| {
            let passed = now.saturating_duration_since(invite.opened);
            let left = INVITE_VALID.checked_sub(passed)?;
            (!left.is_zero()).then_some(left.as_secs())
        });
        let guests = inner.guests.iter().map(|g| {
            json!({
                "id": g.id,
                "name": g.name,
                "agent": g.agent,
                "player": g.pad.as_ref().and_then(|p| p.player()),
                "keyboard": g.keys.is_some(),
                "silent": g.let_go,
            })
        });
        json!({
            "can": self.ready().is_ok(),
            "most": MAX_GUESTS,
            "open_s": open_s,
            "invite": open_s.and(inner.invite.as_ref()).map(|invite| &invite.id),
            "playing": guests.collect::<Vec<_>>(),
        })
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Guests {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What plugs controllers in, if this computer takes any.
    fn ready(&self) -> Result<&dyn PadHost, Refused> {
        let host = self.host.get();
        let host = host.ok_or_else(|| refused(409, "This PC can't plug in controllers"))?;
        host.ready().map_err(|why| refused(409, why))?;
        Ok(host.as_ref())
    }

    /// Lets go for silent guests, and ends those who are gone.
    fn tidy(&self, now: Instant) {
        let silent = |g: &Guest| now.saturating_duration_since(g.heard);
        for guest in &mut self.inner().guests {
            if !guest.let_go && silent(guest) >= LET_GO {
                guest.release();
            }
        }
        self.end(|g| silent(g) >= GONE, "is gone");
        self.end(
            |g| now.saturating_duration_since(g.joined) >= AT_MOST,
            "has been here too long",
        );
    }

    /// Ends the guests `which` picks, and says why in the log. Returns
    /// whether there were any.
    fn end(&self, which: impl Fn(&Guest) -> bool, why: &str) -> bool {
        let gone: Vec<Guest> = {
            let mut inner = self.inner();
            let (gone, stay) = std::mem::take(&mut inner.guests)
                .into_iter()
                .partition(which);
            inner.guests = stay;
            gone
        };
        let any = !gone.is_empty();
        for mut guest in gone {
            guest.release();
            info!("guests: \"{}\" {why}", guest.name);
        }
        any // their controllers are unplugged as each is dropped
    }
}

impl Guest {
    /// Nothing is held any more.
    fn release(&mut self) {
        self.let_go = true;
        if let Some(pad) = &self.pad {
            pad.send(&State::default());
        }
        if let Some(keys) = &self.keys {
            keys.keys(Keys::default());
            keys.mouse(MouseMove::default());
        }
    }
}

impl PadInput {
    fn state(&self) -> State {
        let [left_trigger, right_trigger] = self.triggers;
        let [left_x, left_y, right_x, right_y] = self.sticks;
        State {
            buttons: self.buttons & !crate::xbox360::button::SHARE,
            left_trigger,
            right_trigger,
            left_x,
            left_y,
            right_x,
            right_y,
        }
    }
}

/// `N` random bytes as hex.
fn random<const N: usize>() -> Result<String, Refused> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| refused(500, format!("no random numbers: {e}")))?;
    Ok(hex::encode(&bytes))
}

/// A name as it's shown: printable, on one line and not too long.
fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    name.trim().chars().take(MAX_NAME).collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::xbox360::button;

    type Sent = Arc<Mutex<Vec<Option<State>>>>;

    struct Host(Sent, Arc<Mutex<Vec<(u8, u8)>>>);
    struct Plugged(Sent);

    impl PadHost for Host {
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn plug_pad(&self, _name: &str) -> Result<Box<dyn Pad>, String> {
            Ok(Box::new(Plugged(self.0.clone())))
        }
        fn plug_keys(&self, _name: &str) -> Result<Box<dyn KeysAndMouse>, String> {
            Ok(Box::new(Typed(self.1.clone())))
        }
    }

    struct Typed(Arc<Mutex<Vec<(u8, u8)>>>);

    impl KeysAndMouse for Typed {
        fn keys(&self, held: Keys) {
            self.0.lock().unwrap().push((held.modifiers, held.keys[0]));
        }
        fn mouse(&self, _moved: MouseMove) {}
    }

    impl Pad for Plugged {
        fn send(&self, state: &State) {
            self.0.lock().unwrap().push(Some(*state));
        }
        fn rumble(&self) -> (u8, u8) {
            (200, 10)
        }
        fn player(&self) -> Option<u8> {
            Some(2)
        }
    }

    impl Drop for Plugged {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(None);
        }
    }

    fn guests() -> (Guests, Sent) {
        let (guests, sent) = (Guests::default(), Sent::default());
        assert!(guests
            .host
            .set(Box::new(Host(sent.clone(), Arc::default())))
            .is_ok());
        (guests, sent)
    }

    fn holding(key: &str, buttons: u16) -> Input {
        Input {
            key: key.to_owned(),
            pad: Some(PadInput {
                buttons,
                triggers: [0, 255],
                sticks: [0, 100, 0, 0],
            }),
            keys: Vec::new(),
            mouse: Vec::new(),
        }
    }

    #[test]
    fn only_an_invite_with_a_keyboard_lets_guests_type() {
        let guests = Guests::default();
        let typed: Arc<Mutex<Vec<(u8, u8)>>> = Arc::default();
        let host = Host(Sent::default(), typed.clone());
        assert!(guests.host.set(Box::new(host)).is_ok());
        let now = Instant::now();
        let text = |key: &str| {
            let keys = json!([[2, [4, 0, 0, 0, 0, 0]], [0, [0, 0, 0, 0, 0, 0]]]);
            serde_json::from_value(json!({"key": key, "keys": keys})).unwrap()
        };
        for keyboard in [false, true] {
            let code = guests.invite(keyboard, now).unwrap().0;
            let joined = guests.join(&code, "", String::new(), now).unwrap();
            assert_eq!(joined.keyboard, keyboard);
            let said = guests.input(&text(&joined.key), now).unwrap();
            assert_eq!(said["player"], Value::Null, "no controller for it");
            let typed = typed.lock().unwrap();
            assert_eq!(typed.len(), if keyboard { 2 } else { 0 });
        }
        guests.tidy(now + LET_GO);
        assert_eq!(typed.lock().unwrap()[..], [(2, 4), (0, 0), (0, 0)]);
    }

    #[test]
    fn only_the_open_invite_lets_phones_in_and_only_so_many() {
        let (guests, _) = guests();
        let now = Instant::now();
        let join = |code: &str, at| guests.join(code, " Ana\n ", "Safari".into(), at);
        assert_eq!(join("", now).unwrap_err().status, 403, "none is open");
        let code = guests.invite(false, now).unwrap().0;
        assert_eq!(join("0123", now).unwrap_err().status, 403);
        assert_eq!(join(&code, now + INVITE_VALID).unwrap_err().status, 403);
        let keys: Vec<String> = (0..MAX_GUESTS)
            .map(|_| join(&code, now).unwrap().key)
            .collect();
        assert_eq!(join(&code, now).unwrap_err().status, 409);
        assert_ne!(keys[0], keys[1]);
        let json = guests.json(now);
        assert_eq!(json["playing"][0]["name"], "Ana");
        let text = json.to_string();
        assert!(!text.contains(&code) && !text.contains(&keys[0]), "secrets");

        guests.close_invite();
        guests.leave(&keys[0]);
        assert_eq!(join(&code, now).unwrap_err().status, 403);
        assert_eq!(
            guests.input(&holding(&keys[0], 0), now).unwrap_err().status,
            403
        );
        assert!(guests.input(&holding(&keys[1], 0), now).is_ok());
    }

    #[test]
    fn a_phone_that_shows_the_keyboard_holds_nothing_on_the_controller() {
        let (guests, sent) = guests();
        let now = Instant::now();
        let code = guests.invite(false, now).unwrap().0;
        let key = guests.join(&code, "", String::new(), now).unwrap().key;
        guests.input(&holding(&key, button::A), now).unwrap();
        let mut typing = holding(&key, 0);
        typing.pad = None;
        guests.input(&typing, now).unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&Some(State::default())));
        guests.tidy(now + LET_GO);
        assert_eq!(guests.input(&typing, now).unwrap()["let_go"], true);
        assert_eq!(guests.input(&typing, now).unwrap()["let_go"], false);
    }

    #[test]
    fn a_silent_phone_lets_go_and_then_leaves() {
        let (guests, sent) = guests();
        let now = Instant::now();
        let code = guests.invite(false, now).unwrap().0;
        let key = guests.join(&code, "", String::new(), now).unwrap().key;
        let said = guests
            .input(&holding(&key, button::A | button::SHARE), now)
            .unwrap();
        assert_eq!(
            said,
            json!({"rumble": [200, 10], "player": 2, "let_go": false})
        );
        let first = sent.lock().unwrap()[0].unwrap();
        assert_eq!(
            (first.buttons, first.right_trigger, first.left_y),
            (button::A, 255, 100)
        );
        guests.tidy(now + LET_GO / 2);
        assert_eq!(sent.lock().unwrap().len(), 1);
        guests.tidy(now + LET_GO);
        guests.tidy(now + LET_GO * 2);
        assert_eq!(sent.lock().unwrap()[1..], [Some(State::default())], "once");
        assert_eq!(guests.json(now)["playing"][0]["silent"], true);
        guests.tidy(now + GONE);
        assert_eq!(sent.lock().unwrap().last(), Some(&None), "unplugged");
        assert_eq!(guests.json(now)["playing"], json!([]));
    }
}
