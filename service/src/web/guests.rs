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
//! - **Where it plays.** Chosen in the window as any controller's. A guest can
//!   choose it on the phone only if an admin's invite says so ([`PLACE`]).
//! - **Who invites.** Admins, and operators if `network.operators_add_phones`
//!   says so. `network.phone_controllers` turns phones off here.
//! - **Silence.** The page speaks several times a second. After [`LET_GO`]
//!   without a word everything is let go, so a lost phone can't leave a stick
//!   pushed; after [`GONE`] its controller is unplugged.
//!
//! - **Remote.** An invite can be for a TV box instead: then the phone is its
//!   remote, no controller. It presses a remote's buttons on that box
//!   ([`super::sent_keys`]) and nothing anywhere else, has no player number and
//!   isn't among the devices, and may be silent for as long as it stays.
//!
//! What a guest's controller is on this computer is the service program's
//! ([`PadHost`]).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::sent_keys::Say;
use super::token;
use crate::hex;
use crate::tv::PHONE_REMOTE;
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
/// The longest name, in characters.
const MAX_NAME: usize = 24;

// =============================================================================
// Types
// =============================================================================

/// Connects guests' controllers.
pub trait PadHost: Send + Sync {
    /// Whether the settings let phones play here.
    fn allowed(&self) -> bool;

    /// Whether a guest's controller can play anywhere now.
    ///
    /// # Errors
    /// Why not, for the window.
    fn ready(&self) -> Result<(), String>;

    /// Where controllers can play now: each place as the device setting
    /// `computer` has it, and its name.
    fn places(&self) -> Vec<(String, String)>;

    /// A new controller for the guest called `name`.
    ///
    /// # Errors
    /// Why there can't be one.
    fn plug_pad(&self, name: &str) -> Result<Box<dyn Pad>, String>;

    /// The TV boxes a phone can be the remote of.
    fn tvs(&self) -> Vec<RemoteTv>;

    /// Guest `guest`'s `button` on TV box `tv`. Never waits.
    fn press(&self, tv: &str, button: &str, guest: &str, say: Say);
}

/// A TV box, for a phone that is its remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTv {
    /// Its id in the settings.
    pub id: String,
    /// Its name.
    pub name: String,
    /// It can be reached now.
    pub ready: bool,
    /// Those of [`PHONE_REMOTE`] that do something on it.
    pub buttons: Vec<&'static str>,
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

/// What an invite is for, and what it lets its guests do besides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Allows {
    /// Choose on the phone where it plays, or which TV box it's the remote
    /// of. Only an admin's invite can.
    pub choose: bool,
    /// The phone is this TV box's remote, not a controller.
    pub remote: Option<String>,
}

impl Allows {
    /// Whether it lets them do what only an admin can allow.
    #[must_use]
    pub fn more(&self) -> bool {
        self.choose
    }
}

/// What a guest's page sends, several times a second.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    key: String,
    /// From a controller.
    pad: Option<PadInput>,
    /// From a remote: the names of the buttons held.
    remote: Option<Vec<String>>,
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
    /// Connected with its first input.
    pad: Option<Arc<dyn Pad>>,
    /// What it holds as a remote.
    held: BTreeSet<&'static str>,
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
        self.ready_for(&allows)?;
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
        let Some(allows) = open.map(|invite| invite.allows.clone()) else {
            return Err(refused(403, "This code has expired. Scan a new one."));
        };
        let same = |g: &&Guest| g.allows.remote.is_some() == allows.remote.is_some();
        if inner.guests.iter().filter(same).count() >= MAX_GUESTS {
            return Err(refused(409, "All guest places are taken"));
        }
        if allows.remote.is_none() {
            self.ready()?;
        }
        let name = clean(name);
        let name = if name.is_empty() {
            "Guest".into()
        } else {
            name
        };
        let (key, id) = (random::<32>()?, random::<8>()?);
        info!("guests: \"{name}\" joined with {agent}");
        inner.guests.push(Guest {
            id,
            key: key.clone(),
            name,
            agent,
            allows: allows.clone(),
            pad: None,
            held: BTreeSet::new(),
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
        if let Some(tv) = guest.allows.remote.clone() {
            let held = held(input.remote.as_deref().unwrap_or_default());
            let before = std::mem::replace(&mut guest.held, held.clone());
            let id = guest.id.clone();
            drop(inner); // the host looks at the state, which has the guests
            return self.remote_input(&tv, &id, &before, &held);
        }
        let state = input.pad.as_ref().map(PadInput::state);
        let state = state.ok_or_else(|| refused(400, "not understood"))?;
        let pad = match &mut guest.pad {
            Some(pad) => pad,
            none => {
                let pad = self.ready()?.plug_pad(&guest.name);
                none.insert(Arc::from(pad.map_err(|why| refused(409, why))?))
            }
        };
        pad.send(&state);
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
        let pad = {
            let inner = self.inner();
            let guest = inner.guests.iter().find(|g| token::matches(key, &g.key));
            let guest = guest.filter(|g| g.allows.choose);
            let guest = guest.ok_or_else(|| refused(403, "You can't choose where you play"))?;
            if guest.allows.remote.is_some() {
                drop(inner);
                return self.choose_tv(key, place);
            }
            guest.pad.clone()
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
        let places = places
            .iter()
            .map(|(id, name)| json!({ "id": id, "name": name }));
        Ok(json!({ "at": at, "places": places.collect::<Vec<_>>() }))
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
                "choose": g.allows.choose,
                "remote": g.allows.remote,
                "device": g.pad.as_ref().map(|p| p.address()),
                "silent": g.let_go,
            })
        });
        json!({
            "on": host.is_some_and(|h| h.allowed()),
            "can": ready.is_ok(),
            "why": ready.err().map(|why| why.text),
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
        let host = self.allowed()?;
        host.ready().map_err(|why| refused(409, why))?;
        Ok(host)
    }

    /// Whether what `allows` is for can be had now.
    fn ready_for(&self, allows: &Allows) -> Result<(), Refused> {
        let Some(tv) = &allows.remote else {
            return self.ready().map(drop);
        };
        self.tv(tv).map(drop)
    }

    /// The TV box `id`, for a remote.
    fn tv(&self, id: &str) -> Result<RemoteTv, Refused> {
        let host = self.allowed()?;
        let mut all = host.tvs().into_iter();
        all.find(|tv| tv.id == id)
            .ok_or_else(|| refused(409, "That TV isn't in Blueteeth any more"))
    }

    /// Guest `id` held `before` on `tv`, and holds `held` now.
    fn remote_input(
        &self,
        tv: &str,
        id: &str,
        before: &BTreeSet<&'static str>,
        held: &BTreeSet<&'static str>,
    ) -> Result<Value, Refused> {
        let host = self.allowed()?;
        for button in before.difference(held) {
            host.press(tv, button, id, Say::Up);
        }
        for button in held {
            let still = before.contains(button);
            host.press(tv, button, id, if still { Say::Still } else { Say::Down });
        }
        let tv = self.tv(tv)?;
        Ok(json!({ "tv": tv.name, "ready": tv.ready, "buttons": tv.buttons }))
    }

    /// As [`Self::place`], for the remote with `key`.
    fn choose_tv(&self, key: &str, place: Option<&str>) -> Result<Value, Refused> {
        if let Some(place) = place {
            self.tv(place)?;
        }
        let host = self.allowed()?;
        let at = {
            let mut inner = self.inner();
            let mut all = inner.guests.iter_mut();
            let guest = all.find(|g| token::matches(key, &g.key));
            let guest = guest.ok_or_else(|| refused(403, "You can't choose where you play"))?;
            if let Some(place) = place {
                guest.release(Some(host));
                guest.allows.remote = Some(place.to_owned());
            }
            guest.allows.remote.clone()
        };
        let all = host.tvs().into_iter();
        let places = all.map(|tv| json!({ "id": tv.id, "name": tv.name }));
        Ok(json!({ "at": at, "places": places.collect::<Vec<_>>() }))
    }

    /// The host, if phones may be used here at all.
    fn allowed(&self) -> Result<&dyn PadHost, Refused> {
        let host = self.host.get();
        let host = host.ok_or_else(|| refused(409, "This PC can't plug in controllers"))?;
        if !host.allowed() {
            return Err(refused(409, "Phones as controllers are turned off"));
        }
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
                guest.release(self.host.get().map(AsRef::as_ref));
            }
        }
        // A remote lies about until it's needed again.
        let gone = |g: &Guest| g.allows.remote.is_none() && silent(g) >= GONE;
        self.end(gone, "is gone");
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
            guest.release(self.host.get().map(AsRef::as_ref));
            info!("guests: \"{}\" {why}", guest.name);
        }
        any // their controllers go as each is dropped
    }
}

impl Guest {
    /// Nothing is held any more.
    fn release(&mut self, host: Option<&dyn PadHost>) {
        self.let_go = true;
        let held = std::mem::take(&mut self.held);
        if let (Some(host), Some(tv)) = (host, &self.allows.remote) {
            for button in held {
                host.press(tv, button, &self.id, Say::Up);
            }
        }
        if let Some(pad) = &self.pad {
            pad.send(&State::default());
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

/// The buttons of a remote among `names`.
fn held(names: &[String]) -> BTreeSet<&'static str> {
    let all = PHONE_REMOTE.iter().map(|(name, _)| *name);
    all.filter(|name| names.iter().any(|n| n == name)).collect()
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

    type Presses = Arc<Mutex<Vec<(String, String, Say)>>>;

    struct Host(Sent, Arc<AtomicBool>, Presses);
    struct Plugged(Sent, Mutex<String>);

    const PLAYS: Allows = Allows {
        choose: false,
        remote: None,
    };

    impl PadHost for Host {
        fn allowed(&self) -> bool {
            !self.1.load(Ordering::Relaxed)
        }
        fn places(&self) -> Vec<(String, String)> {
            [("this", "GAMING-PC"), ("node:N1", "Switch")]
                .map(|(id, name)| (id.to_owned(), name.to_owned()))
                .into()
        }
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn plug_pad(&self, _name: &str) -> Result<Box<dyn Pad>, String> {
            Ok(Box::new(Plugged(self.0.clone(), Mutex::new("this".into()))))
        }
        fn tvs(&self) -> Vec<RemoteTv> {
            let tv = |id: &str, name: &str| RemoteTv {
                id: id.into(),
                name: name.into(),
                ready: true,
                buttons: vec!["Up", "Select"],
            };
            vec![tv("t1", "Living room TV"), tv("t2", "Bedroom TV")]
        }
        fn press(&self, tv: &str, button: &str, _guest: &str, say: Say) {
            let press = (tv.to_owned(), button.to_owned(), say);
            self.2.lock().unwrap().push(press);
        }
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
            remote: None,
        }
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
    fn a_phone_that_was_silent_is_told_it_let_go() {
        let (guests, sent) = guests();
        let now = Instant::now();
        let code = guests.invite(PLAYS, now).unwrap().0;
        let key = guests.join(&code, "", String::new(), now).unwrap().key;
        let held = holding(&key, button::A);
        guests.input(&held, now).unwrap();
        guests.tidy(now + LET_GO);
        assert_eq!(sent.lock().unwrap().last(), Some(&Some(State::default())));
        assert_eq!(guests.input(&held, now).unwrap()["let_go"], true);
        assert_eq!(guests.input(&held, now).unwrap()["let_go"], false);
    }

    #[test]
    fn a_phone_chooses_where_it_plays_only_if_its_invite_says_so() {
        let (guests, _) = guests();
        let now = Instant::now();
        let join = |choose| {
            let code = guests
                .invite(
                    Allows {
                        choose,
                        remote: None,
                    },
                    now,
                )
                .unwrap()
                .0;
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
    fn a_remote_holds_its_buttons_on_its_tv_only_and_may_rest() {
        let (guests, presses) = (Guests::default(), Presses::default());
        let host = Host(Sent::default(), Arc::default(), presses.clone());
        assert!(guests.host.set(Box::new(host)).is_ok());
        let now = Instant::now();
        let remote = |tv: &str, choose| Allows {
            choose,
            remote: Some(tv.to_owned()),
        };
        let said = || std::mem::take(&mut *presses.lock().unwrap());
        let press = |tv: &str, button: &str, say| (tv.to_owned(), button.to_owned(), say);
        assert_eq!(
            guests
                .invite(remote("gone", false), now)
                .unwrap_err()
                .status,
            409
        );
        let code = guests.invite(remote("t1", false), now).unwrap().0;
        let key = guests.join(&code, "", String::new(), now).unwrap().key;
        let holds = |key: &str, names: &[&str], at| {
            let remote = Some(names.iter().map(|n| (*n).to_owned()).collect());
            let input = Input {
                key: key.to_owned(),
                pad: None,
                remote,
            };
            guests.input(&input, at).unwrap()
        };
        let answer = holds(&key, &["Select", "key:04"], now);
        assert_eq!(answer["tv"], "Living room TV");
        assert_eq!(answer["buttons"], json!(["Up", "Select"]));
        assert_eq!(said(), [press("t1", "Select", Say::Down)], "no other keys");
        holds(&key, &["Select", "Up"], now);
        let both = [
            press("t1", "Select", Say::Still),
            press("t1", "Up", Say::Down),
        ];
        assert_eq!(said(), both);
        holds(&key, &["Up"], now);
        let one = [
            press("t1", "Select", Say::Up),
            press("t1", "Up", Say::Still),
        ];
        assert_eq!(said(), one);
        assert_eq!(guests.place(&key, Some("t2")).unwrap_err().status, 403);

        guests.tidy(now + LET_GO);
        assert_eq!(said(), [press("t1", "Up", Say::Up)], "silent");
        guests.tidy(now + GONE * 2);
        assert_eq!(guests.json(now)["playing"][0]["remote"], "t1", "it stays");
        guests.tidy(now + AT_MOST);
        assert_eq!(guests.json(now)["playing"], json!([]));

        let code = guests.invite(remote("t1", true), now).unwrap().0;
        let key = guests.join(&code, "", String::new(), now).unwrap().key;
        holds(&key, &["Up"], now);
        said();
        assert_eq!(guests.place(&key, None).unwrap()["at"], "t1");
        assert_eq!(guests.place(&key, Some("this")).unwrap_err().status, 409);
        assert_eq!(guests.place(&key, Some("t2")).unwrap()["at"], "t2");
        assert_eq!(said(), [press("t1", "Up", Say::Up)]);
        holds(&key, &["Up"], now);
        assert_eq!(said(), [press("t2", "Up", Say::Down)]);
    }

    #[test]
    fn turned_off_everyone_goes() {
        let (guests, off) = (Guests::default(), Arc::new(AtomicBool::new(false)));
        let host = Host(Sent::default(), off.clone(), Arc::default());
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
