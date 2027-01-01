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
//!   admin's can: a keyboard can do anything on the computer. They stay on
//!   this computer, or follow the controller to others if the invite says so
//!   ([`Allows::every_pc`]).
//! - **Where it plays.** Chosen in the window as any controller's. A guest can
//!   choose it on the phone only if an admin's invite says so ([`PLACE`]).
//! - **Who invites.** Admins, and operators if `network.operators_add_phones`
//!   says so. `network.phone_controllers` turns phones off here.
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
use crate::computers::THIS;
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
/// Where it asks where it can play, and chooses.
pub const PLACE: &str = "/api/v1/guest/place";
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

/// Connects guests' controllers, and plugs in their keyboards.
pub trait PadHost: Send + Sync {
    /// Whether the settings let phones play here.
    fn allowed(&self) -> bool;

    /// Whether a guest's controller can play anywhere now.
    ///
    /// # Errors
    /// Why not, for the window.
    fn ready(&self) -> Result<(), String>;

    /// Whether a guest's keyboard and mouse can be used on this computer, or
    /// with `every_pc` on any.
    ///
    /// # Errors
    /// Why not, for the window.
    fn types(&self, every_pc: bool) -> Result<(), String>;

    /// Where controllers can play now: each place as the device setting
    /// `computer` has it, and its name.
    fn places(&self) -> Vec<(String, String)>;

    /// A new controller for the guest called `name`, with the phone's `number` if
    /// its keyboard has one.
    ///
    /// # Errors
    /// Why there can't be one.
    fn plug_pad(&self, name: &str, number: Option<u8>) -> Result<Box<dyn Pad>, String>;

    /// A keyboard and mouse for the guest called `name`: on this computer, or
    /// with `every_pc` where their controller plays.
    ///
    /// # Errors
    /// Why there can't be one.
    fn plug_keys(&self, name: &str, every_pc: bool) -> Result<Box<dyn KeysAndMouse>, String>;
}

/// A guest's keyboard and mouse, unplugged when it's dropped.
pub trait KeysAndMouse: Send {
    /// Sends which keys are held.
    fn keys(&self, held: Keys);
    /// Sends how the mouse moved and what is held on it.
    fn mouse(&self, moved: MouseMove);
    /// The phone's number, which its controller has to get for them to
    /// follow it ([`PadHost::plug_pad`]).
    fn number(&self) -> Option<u8>;
}

/// A guest's controller, disconnected when it's dropped.
pub trait Pad: Send + Sync {
    /// Sends what is held.
    fn send(&self, state: &State);
    /// How strongly it's to rumble now: the strong and the weak motor.
    fn rumble(&self) -> (u8, u8);
    /// Its player number.
    fn player(&self) -> Option<u8>;
    /// The address it has among the devices.
    fn address(&self) -> String;
    /// Where it plays, as in [`PadHost::places`].
    fn place(&self) -> Option<String>;
    /// Has it play at `place`.
    ///
    /// # Errors
    /// Why it can't.
    fn play_at(&self, place: &str) -> Result<(), Refused>;
}

/// What an invite lets its guests do besides playing. Only an admin's can.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Allows {
    /// Use a keyboard and mouse on this computer.
    pub keyboard: bool,
    /// Use them on every computer the controller is moved to.
    pub every_pc: bool,
    /// Choose on the phone where it plays.
    pub choose: bool,
}

impl Allows {
    /// Whether it lets them do any of it.
    #[must_use]
    pub fn any(self) -> bool {
        self != Self::default()
    }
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
    /// What it may do.
    pub allows: Allows,
}

/// An open invite.
struct Invite {
    /// Its public id: windows tell with it whether they show this one.
    id: String,
    code: String,
    opened: Instant,
    allows: Allows,
}

struct Guest {
    /// Its public id.
    id: String,
    key: String,
    name: String,
    /// Such as "Safari on iPhone".
    agent: String,
    allows: Allows,
    /// Connected when it's first used: a guest who only types is no player.
    pad: Option<Arc<dyn Pad>>,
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

    /// Opens an invite, in place of any before, that lets guests do what
    /// `allows` says. Returns its code and its public id.
    ///
    /// # Errors
    /// 409 if this computer can't take guests; 500 without random numbers.
    pub fn invite(&self, allows: Allows, now: Instant) -> Result<(String, String), Refused> {
        let host = self.ready()?;
        if allows.keyboard {
            host.types(allows.every_pc)
                .map_err(|why| refused(409, why))?;
        }
        let (code, id) = (random::<16>()?, random::<8>()?);
        self.inner().invite = Some(Invite {
            id: id.clone(),
            code: code.clone(),
            opened: now,
            allows,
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
        let Some(allows) = open.map(|invite| invite.allows) else {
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
        let keys = allows
            .keyboard
            .then(|| host.plug_keys(&name, allows.every_pc));
        let keys = keys.transpose();
        let keys = keys.map_err(|why| refused(409, why))?;
        info!("guests: \"{name}\" joined with {agent}");
        inner.guests.push(Guest {
            id,
            key: key.clone(),
            name,
            agent,
            allows,
            pad: None,
            keys,
            joined: now,
            heard: now,
            let_go: false,
        });
        Ok(Joined { key, allows })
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
                    let number = guest.keys.as_ref().and_then(|keys| keys.number());
                    let pad = self.ready()?.plug_pad(&guest.name, number);
                    none.insert(Arc::from(pad.map_err(|why| refused(409, why))?))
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

    /// Where the guest with `key` can play and plays; with `place`, it plays
    /// there from now on.
    ///
    /// # Errors
    /// 403 if it's no guest or its invite doesn't let it choose; 409 if it
    /// can't play there now.
    pub fn place(&self, key: &str, place: Option<&str>) -> Result<Value, Refused> {
        let (pad, allows) = {
            let inner = self.inner();
            let guest = inner.guests.iter().find(|g| token::matches(key, &g.key));
            let guest = guest.filter(|g| g.allows.choose);
            let guest = guest.ok_or_else(|| refused(403, "You can't choose where you play"))?;
            (guest.pad.clone(), guest.allows)
        };
        let pad = pad.ok_or_else(|| refused(409, "Your controller isn't connected yet"))?;
        let places = self.ready()?.places();
        if let Some(place) = place {
            if !places.iter().any(|(id, _)| id == place) {
                return Err(refused(409, "You can't play there now"));
            }
            pad.play_at(place)?;
        }
        let at = place.map(str::to_owned).or_else(|| pad.place());
        // A console takes no keyboard: it's on this computer meanwhile.
        let follows = |id: &&String| allows.every_pc && crate::console::node_of(id).is_none();
        let typed = at.as_ref().filter(follows).map_or(THIS, String::as_str);
        let typed = places.iter().find(|(id, _)| allows.keyboard && id == typed);
        let types_on = typed.map(|(_, name)| name);
        let places = places
            .iter()
            .map(|(id, name)| json!({ "id": id, "name": name }));
        Ok(json!({ "at": at, "types_on": types_on, "places": places.collect::<Vec<_>>() }))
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
        let host = self.host.get();
        let ready = self.ready();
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
                "every_pc": g.keys.is_some() && g.allows.every_pc,
                "choose": g.allows.choose,
                "device": g.pad.as_ref().map(|p| p.address()),
                "silent": g.let_go,
            })
        });
        json!({
            "on": host.is_some_and(|h| h.allowed()),
            "can": ready.is_ok(),
            "why": ready.err().map(|why| why.text),
            "types": host.is_some_and(|h| h.types(false).is_ok()),
            "types_every_pc": host.is_some_and(|h| h.types(true).is_ok()),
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

    /// What connects controllers, if phones can play.
    fn ready(&self) -> Result<&dyn PadHost, Refused> {
        let host = self.host.get();
        let host = host.ok_or_else(|| refused(409, "This PC can't plug in controllers"))?;
        if !host.allowed() {
            return Err(refused(409, "Phones as controllers are turned off"));
        }
        host.ready().map_err(|why| refused(409, why))?;
        Ok(host.as_ref())
    }

    /// Lets go for silent guests, and ends those who are gone.
    fn tidy(&self, now: Instant) {
        if self.host.get().is_some_and(|host| !host.allowed()) {
            self.close_invite();
            self.end(|_| true, "goes: phones as controllers were turned off");
            return;
        }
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
        any // their controllers go as each is dropped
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
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::xbox360::button;

    type Sent = Arc<Mutex<Vec<Option<State>>>>;

    struct Host(Sent, Arc<Mutex<Vec<(u8, u8)>>>, Arc<AtomicBool>);
    struct Plugged(Sent, Mutex<String>);

    const TYPES: Allows = Allows {
        keyboard: true,
        every_pc: false,
        choose: false,
    };
    const PLAYS: Allows = Allows {
        keyboard: false,
        every_pc: false,
        choose: false,
    };

    impl PadHost for Host {
        fn allowed(&self) -> bool {
            !self.2.load(Ordering::Relaxed)
        }
        fn types(&self, _every_pc: bool) -> Result<(), String> {
            Ok(())
        }
        fn places(&self) -> Vec<(String, String)> {
            [
                ("this", "GAMING-PC"),
                ("node:N1", "Switch"),
                ("RC1", "DESK"),
            ]
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .into()
        }
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn plug_pad(&self, _name: &str, _number: Option<u8>) -> Result<Box<dyn Pad>, String> {
            Ok(Box::new(Plugged(self.0.clone(), Mutex::new("this".into()))))
        }
        fn plug_keys(&self, _name: &str, _every_pc: bool) -> Result<Box<dyn KeysAndMouse>, String> {
            Ok(Box::new(Typed(self.1.clone())))
        }
    }

    struct Typed(Arc<Mutex<Vec<(u8, u8)>>>);

    impl KeysAndMouse for Typed {
        fn keys(&self, held: Keys) {
            self.0.lock().unwrap().push((held.modifiers, held.keys[0]));
        }
        fn number(&self) -> Option<u8> {
            None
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
        fn address(&self) -> String {
            "0E:50:48:00:00:00".into()
        }
        fn place(&self) -> Option<String> {
            Some(self.1.lock().unwrap().clone())
        }
        fn play_at(&self, place: &str) -> Result<(), Refused> {
            *self.1.lock().unwrap() = place.to_owned();
            Ok(())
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
            .set(Box::new(Host(sent.clone(), Arc::default(), Arc::default())))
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
        let host = Host(Sent::default(), typed.clone(), Arc::default());
        assert!(guests.host.set(Box::new(host)).is_ok());
        let now = Instant::now();
        let text = |key: &str| {
            let keys = json!([[2, [4, 0, 0, 0, 0, 0]], [0, [0, 0, 0, 0, 0, 0]]]);
            serde_json::from_value(json!({"key": key, "keys": keys})).unwrap()
        };
        for allows in [PLAYS, TYPES] {
            let code = guests.invite(allows, now).unwrap().0;
            let joined = guests.join(&code, "", String::new(), now).unwrap();
            assert_eq!(joined.allows, allows);
            let said = guests.input(&text(&joined.key), now).unwrap();
            assert_eq!(said["player"], Value::Null, "no controller for it");
            let typed = typed.lock().unwrap();
            assert_eq!(typed.len(), if allows.keyboard { 2 } else { 0 });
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
        let code = guests.invite(PLAYS, now).unwrap().0;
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
        let code = guests.invite(PLAYS, now).unwrap().0;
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
    fn a_phone_chooses_where_it_plays_only_if_its_invite_says_so() {
        let (guests, _) = guests();
        let now = Instant::now();
        let join = |choose| {
            let allows = Allows { choose, ..PLAYS };
            let code = guests.invite(allows, now).unwrap().0;
            let key = guests.join(&code, "", String::new(), now).unwrap().key;
            (guests.place(&key, None).map_err(|e| e.status), key)
        };
        let (said, key) = join(false);
        assert_eq!(said, Err(403));
        guests.input(&holding(&key, 0), now).unwrap();
        assert_eq!(guests.place(&key, Some("this")).unwrap_err().status, 403);
        let (said, key) = join(true);
        assert_eq!(said, Err(409), "no controller yet");
        guests.input(&holding(&key, 0), now).unwrap();
        let said = guests.place(&key, None).unwrap();
        assert_eq!(said["at"], "this");
        assert_eq!(
            said["places"][1],
            json!({"id": "node:N1", "name": "Switch"})
        );
        assert_eq!(guests.place(&key, Some("gone")).unwrap_err().status, 409);
        guests.place(&key, Some("node:N1")).unwrap();
        assert_eq!(guests.place(&key, None).unwrap()["at"], "node:N1");
        assert_eq!(guests.place("", None).unwrap_err().status, 403);
    }

    #[test]
    fn a_guest_is_told_which_computer_it_types_on() {
        let (guests, _) = guests();
        let now = Instant::now();
        let typed = |keyboard, every_pc, place: &str| {
            let allows = Allows {
                keyboard,
                every_pc,
                choose: true,
            };
            let code = guests.invite(allows, now).unwrap().0;
            let key = guests.join(&code, "", String::new(), now).unwrap().key;
            guests.input(&holding(&key, 0), now).unwrap();
            let said = guests.place(&key, Some(place)).unwrap()["types_on"].clone();
            guests.leave(&key);
            said
        };
        assert_eq!(typed(true, true, "RC1"), "DESK");
        assert_eq!(typed(true, false, "RC1"), "GAMING-PC");
        assert_eq!(typed(true, true, "node:N1"), "GAMING-PC", "no console");
        assert_eq!(typed(false, false, "RC1"), Value::Null);
    }

    #[test]
    fn turned_off_everyone_goes() {
        let (guests, off) = (Guests::default(), Arc::new(AtomicBool::new(false)));
        let host = Host(Sent::default(), Arc::default(), off.clone());
        assert!(guests.host.set(Box::new(host)).is_ok());
        let now = Instant::now();
        let code = guests.invite(PLAYS, now).unwrap().0;
        guests.join(&code, "", String::new(), now).unwrap();
        guests.tidy(now);
        assert_eq!(guests.json(now)["playing"].as_array().unwrap().len(), 1);
        off.store(true, Ordering::Relaxed);
        guests.tidy(now);
        let json = guests.json(now);
        assert_eq!(json["playing"], json!([]));
        assert!(json["on"] == false && json["can"] == false && json["open_s"].is_null());
        assert_eq!(guests.invite(PLAYS, now).unwrap_err().status, 409);
    }

    #[test]
    fn a_silent_phone_lets_go_and_then_leaves() {
        let (guests, sent) = guests();
        let now = Instant::now();
        let code = guests.invite(PLAYS, now).unwrap().0;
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
