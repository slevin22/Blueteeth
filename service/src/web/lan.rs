//! Opening the window from other devices (docs/lan-window.md, option a):
//! the sign-in, the sessions it gives, and what they may do.
//!
//! - **Sign-in code.** The PC's window or an admin's browser asks for one
//!   (`POST /api/v1/lan/code`): 6 random digits, valid [`CODE_VALID`], void after
//!   [`CODE_TRIES`] wrong tries or one right one. Only that answer holds
//!   it; the state says only that one is open.
//! - **Throttle.** Each address may try [`IP_TRIES`] codes per
//!   [`IP_WINDOW`], right or wrong; more are refused (429) unread. And
//!   across all addresses together: [`ALL_WRONG`] failed tries within
//!   [`ALL_WINDOW`] void the open code and pause sign-in (no new code, no
//!   tries) for [`PAUSE`]; this PC's window shows it.
//! - **Session.** A right code gives the browser a random 256-bit id in the
//!   cookie [`COOKIE`] (`Secure; HttpOnly; SameSite=Strict; Path=/`, 30
//!   days). Only its SHA-256 is kept, in [`SESSIONS_FILE`] in the secrets
//!   folder, with a short summary of the browser, its address and when it
//!   was last seen. Sessions end after [`SESSION_DAYS`] (from sign-in, not
//!   renewed) or when removed on the Network page.
//! - **Only on this PC** ([`local_only`]): pairings export and import,
//!   reset, flashing boards, join codes and computers, signing keys and
//!   the sign-in itself. Over the network these are refused 403, and any
//!   API path this module doesn't know to be allowed ([`lan_allowed`]) is
//!   too, so a route added later stays on this PC until it is listed.
//!
//! Pure apart from the sessions file: times are passed in, so it's tested
//! directly. The listener is in [`super::lan_tls`].

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_config::access::Role;
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{info, warn};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::http::{route, Route};
use super::pairing::{refused, Refused};
use super::settings::Access;
use super::standing::{Account, Accounts};
use super::time::rfc3339;
use crate::hex;
use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The session cookie. `__Host-` makes browsers take it only from a secure
/// page, for the whole site, never for another host.
pub const COOKIE: &str = "__Host-blueteeth";

/// The session cookie's names before the renames (docs/rename.md),
/// still read so phones signed in then stay signed in; never set.
pub const OLD_COOKIES: [&str; 2] = ["__Host-roambt", "__Host-roamba"];

/// How long a session lasts, days.
pub const SESSION_DAYS: u64 = 30;

/// How long a sign-in code is valid.
pub const CODE_VALID: Duration = Duration::from_secs(120);

/// Wrong tries a code takes before it is void.
pub const CODE_TRIES: u8 = 5;

/// Sign-in tries one address may make per [`IP_WINDOW`].
pub const IP_TRIES: u32 = 10;

/// See [`IP_TRIES`].
pub const IP_WINDOW: Duration = Duration::from_secs(600);

/// Failed sign-in tries (a wrong code, or none open) from all addresses
/// together within [`ALL_WINDOW`] that pause sign-in.
pub const ALL_WRONG: usize = 30;

/// See [`ALL_WRONG`].
pub const ALL_WINDOW: Duration = Duration::from_secs(600);

/// How long sign-in is paused after [`ALL_WRONG`].
pub const PAUSE: Duration = Duration::from_secs(600);

/// Sessions kept at most; the oldest goes when another signs in.
pub const MAX_SESSIONS: usize = 32;

/// Addresses whose tries are remembered at most.
const MAX_TRACKED: usize = 1024;

/// The sessions' file in the secrets folder.
pub const SESSIONS_FILE: &str = "lan-sessions.json";

/// "Last seen" is written to the file at most this often.
const SEEN_SAVE: Duration = Duration::from_secs(300);

/// What a refused request over the network is told.
pub const ONLY_HERE: &str = "Only on this PC";

const DAY: u64 = 86_400;

// =============================================================================
// Types
// =============================================================================

/// One signed-in device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    /// A public handle, for Remove (16 hex digits; not the secret).
    pub id: String,
    /// SHA-256 of the secret, hex.
    hash: String,
    /// The browser, such as "Safari on iPhone".
    pub agent: String,
    /// The address it was last seen from.
    pub ip: String,
    /// When it signed in, seconds since 1970.
    pub created: u64,
    /// When it was last seen, seconds since 1970.
    pub seen: u64,
    /// The account it signed in with (`docs/sign-in.md`), such as
    /// "ana@example.com via Authentik"; `None` for the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// What it may do (sessions from before roles: admin, as they were);
    /// an account's as of the last [`Lan::review`].
    #[serde(default)]
    pub role: Role,
    /// Who the account is, to ask again whether it may sign in (none for
    /// the code, nor in a session from 0.9.4 or older until it's reviewed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    who: Option<Account>,
}

/// Whether `role` may send `method` to `path`, without its query (over the
/// network, one [`lan_allowed`] lets through). What isn't named here is an
/// admin's.
#[must_use]
pub fn role_allows(role: Role, method: &str, path: &str) -> bool {
    if role == Role::Admin {
        return true;
    }
    let reads = matches!(method, "GET" | "HEAD");
    if reads && !path.starts_with("/api/") {
        return true; // the page's files
    }
    let device = |action: &str| {
        path.strip_prefix("/api/v1/devices/")
            .and_then(|rest| rest.strip_suffix(action))
            .is_some_and(|address| crate::hex::parse_address(address).is_some())
    };
    if reads {
        // Not the log, its files and diagnostics.
        return match path {
            "/api/v1/status" | "/api/v1/state" | "/api/v1/events" | "/api/v1/settings"
            | "/api/v1/signal" => true,
            // That something was pressed somewhere, not what.
            "/api/v1/inputs" => role != Role::Limited,
            // Has a node watch its radio.
            "/api/v1/radio" => role == Role::Operator,
            // For the tray's pop-up of a quick switch.
            "/api/v1/popup" => role == Role::Limited,
            // Without what is typed, unless for an admin.
            _ => device("/diagnose") && role != Role::Limited,
        };
    }
    if path == "/api/v1/lan/sign-out" {
        return role != Role::Limited;
    }
    match role {
        Role::Admin => true,
        Role::ReadOnly => false,
        Role::Limited => match method {
            "POST" => {
                [
                    "/reconnect",
                    "/reconnect-bluetooth",
                    "/identify",
                    "/node",
                    "/play-here",
                    "/give-back",
                ]
                .iter()
                .any(|action| device(action))
                    || path
                        .strip_prefix("/api/v1/quick-switches/")
                        .and_then(|rest| rest.strip_suffix("/run"))
                        .is_some_and(super::quick::valid_id)
                    || presses_sent_keys(path)
                    // The tray's: what runs on this screen, and the answer
                    // to a question shown there.
                    || path == "/api/v1/programs"
                    || path
                        .strip_prefix("/api/v1/automations/asks/")
                        .is_some_and(super::quick::valid_id)
            }
            // Where it plays, and no more (`super::limited::allows`).
            "PATCH" => device(""),
            _ => false,
        },
        Role::Operator => {
            let lower = path.to_ascii_lowercase();
            // Listening for a quick switch's buttons, over and over, could
            // tell what is typed on a keyboard: for an admin.
            if lower.starts_with("/api/v1/devices/") && lower.ends_with("/buttons") {
                return false;
            }
            // Keys set up for a PC could type commands there, so an admin
            // does that. What there is may be pressed.
            if method == "POST" && presses_sent_keys(&lower) {
                return true;
            }
            [
                "/api/v1/devices/",
                "/api/v1/forgotten/",
                "/api/v1/quick-switches",
                "/api/v1/rooms",
                "/api/v1/button-profiles",
                "/api/v1/guests/",
                "/api/v1/coverage",
            ]
            .iter()
            .any(|p| lower.starts_with(p))
                || matches!(
                    lower.as_str(),
                    "/api/v1/pair" | "/api/v1/pair/input" | "/api/v1/scan" | "/api/v1/scan/results"
                )
        }
    }
}

/// `POST /api/v1/sent-keys/<id>/run`.
fn presses_sent_keys(path: &str) -> bool {
    path.strip_prefix("/api/v1/sent-keys/")
        .and_then(|rest| rest.strip_suffix("/run"))
        .is_some_and(super::quick::valid_id)
}

/// What a role may not do, for the window.
#[must_use]
pub fn role_refusal(role: Role) -> &'static str {
    match role {
        Role::Operator => {
            "Your account changes devices and pairing only. An admin can change the rest."
        }
        Role::Limited => {
            "Your account on this PC sees and moves devices only. Ask an administrator of this PC."
        }
        _ => "Your account can look but not change anything. An admin can change that.",
    }
}

/// Why a sign-in was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInError {
    /// Too many tries from this address; try again in this many seconds.
    Throttled(u64),
    /// Too many failed tries from all addresses together: sign-in is
    /// paused for this many seconds.
    Paused(u64),
    /// No code is open (none asked for, expired, used or void).
    NoCode,
    /// Wrong; this many tries are left for this code (0: it is void now).
    Wrong(u8),
}

/// What another server's code check found ([`Lan::check_for_another`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCheck {
    /// The open code: used now.
    Right,
    /// Not the open code; this many tries are left for it.
    Wrong(u8),
    /// No code is open here (or signing in is paused).
    NoneOpen,
}

/// The listener's status, for the Network page.
#[derive(Debug, Clone, Default)]
pub struct Status {
    /// Listening now.
    pub running: bool,
    /// Why it isn't, if it should be.
    pub error: Option<String>,
    /// The names and addresses the certificate holds (and `Host` may be).
    pub names: Vec<String>,
    /// The certificate's SHA-256 fingerprint.
    pub fingerprint: Option<String>,
}

/// The sign-ins, sessions and listener status.
pub struct Lan {
    /// The secrets folder; `None` keeps everything in memory (tests).
    dir: Option<PathBuf>,
    /// The HTTPS port.
    port: u16,
    inner: Mutex<Inner>,
}

struct Code {
    digits: String,
    until: Instant,
    wrong: u8,
}

struct Tries {
    since: Instant,
    count: u32,
}

#[derive(Default)]
struct Inner {
    code: Option<Code>,
    tries: HashMap<IpAddr, Tries>,
    /// When recent failed tries were made, from any address (at most
    /// [`ALL_WRONG`]).
    failed: VecDeque<Instant>,
    /// Sign-in is paused until then.
    paused_until: Option<Instant>,
    /// `None` until read from the file.
    sessions: Option<Vec<Session>>,
    seen_saved: Option<Instant>,
    /// The settings and accounts every session was last held against.
    reviewed: Option<(Access, Accounts)>,
    status: Status,
    tls: Option<Arc<ServerConfig>>,
    /// The account last turned away because "Who may sign in" lacks it, and
    /// how it signed in (`oidc` or `ldap`): the window offers to add it.
    not_let_in: Option<(&'static str, String)>,
}

// =============================================================================
// Public API
// =============================================================================

impl Lan {
    /// Sign-ins kept in `dir` (the secrets folder), for the HTTPS server on
    /// `port`. Nothing is read until needed.
    #[must_use]
    pub fn new(dir: Option<PathBuf>, port: u16) -> Self {
        Self {
            dir,
            port,
            inner: Mutex::new(Inner::default()),
        }
    }

    /// The HTTPS port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The secrets folder.
    #[must_use]
    pub fn dir(&self) -> Option<&std::path::Path> {
        self.dir.as_deref()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ---------- the listener's status ----------

    /// Sets the status (the listener calls this).
    pub fn set_status(&self, status: Status, tls: Option<Arc<ServerConfig>>) {
        let mut inner = self.inner();
        if !status.running {
            inner.code = None;
        }
        inner.status = status;
        inner.tls = tls;
    }

    /// The status.
    #[must_use]
    pub fn status(&self) -> Status {
        self.inner().status.clone()
    }

    /// The TLS settings new connections use.
    #[must_use]
    pub fn tls(&self) -> Option<Arc<ServerConfig>> {
        self.inner().tls.clone()
    }

    /// Whether `host` (a `Host` header) is this PC on the HTTPS port: one
    /// of the certificate's names, with the port.
    #[must_use]
    pub fn host_ok(&self, host: Option<&str>) -> bool {
        let Some(host) = host.map(str::trim) else {
            return false;
        };
        let Some((name, port)) = host.rsplit_once(':') else {
            return false;
        };
        port == self.port.to_string()
            && self
                .inner()
                .status
                .names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(name))
    }

    /// Whether `origin` (an `Origin` header) is this PC's HTTPS origin.
    /// `None` passes: [`super::http::Window::screen_lan`] decides when one
    /// is needed.
    #[must_use]
    pub fn origin_ok(&self, origin: Option<&str>) -> bool {
        origin.is_none_or(|origin| {
            origin
                .trim()
                .strip_prefix("https://")
                .is_some_and(|host| self.host_ok(Some(host)))
        })
    }

    // ---------- sign-in codes ----------

    /// Opens a new sign-in code (any open one is void): the digits and how
    /// many seconds it is valid.
    ///
    /// # Errors
    /// [`Refused`] 409 while not listening, 429 while sign-in is paused,
    /// 500 without random numbers.
    pub fn open_code(&self, now: Instant) -> Result<(String, u64), Refused> {
        let mut inner = self.inner();
        if !inner.status.running {
            return Err(refused(
                409,
                "Turn on \u{201c}Open this window from other PCs, phones and tablets\u{201d} first",
            ));
        }
        if let Some(left) = paused_s(&inner, now) {
            return Err(refused(429, paused_text(left)));
        }
        let digits = random_code().ok_or_else(|| refused(500, "no random numbers"))?;
        inner.code = Some(Code {
            digits: digits.clone(),
            until: now + CODE_VALID,
            wrong: 0,
        });
        info!("window: a sign-in code for another device is open for 2 minutes");
        Ok((digits, CODE_VALID.as_secs()))
    }

    /// Voids the open code, if any.
    pub fn cancel_code(&self) {
        self.inner().code = None;
    }

    /// Seconds left of the pause after too many failed tries, if paused.
    #[must_use]
    pub fn paused_s(&self, now: Instant) -> Option<u64> {
        paused_s(&self.inner(), now)
    }

    /// Seconds left on the open code, if one is open.
    #[must_use]
    pub fn code_open_s(&self, now: Instant) -> Option<u64> {
        let inner = self.inner();
        let code = inner.code.as_ref()?;
        let left = code.until.saturating_duration_since(now);
        (!left.is_zero()).then(|| {
            left.as_millis()
                .div_ceil(1000)
                .try_into()
                .unwrap_or(u64::MAX)
        })
    }

    /// A sign-in from `ip` with `typed`: a new session's secret (for the
    /// cookie) if it is the open code. `agent` is the `User-Agent`; only a
    /// summary of it is kept.
    ///
    /// # Errors
    /// See [`SignInError`].
    pub fn sign_in(
        &self,
        ip: IpAddr,
        typed: &str,
        agent: Option<&str>,
        now: Instant,
        wall: SystemTime,
    ) -> Result<String, SignInError> {
        let mut inner = self.inner();
        self.sessions_mut(&mut inner, seconds(wall));
        count_try(&mut inner, ip, now)?;
        match check_code(&mut inner, typed, now) {
            CodeCheck::Right => {}
            CodeCheck::NoneOpen => return Err(failed(&mut inner, now, SignInError::NoCode)),
            CodeCheck::Wrong(left) => {
                return Err(failed(&mut inner, now, SignInError::Wrong(left)))
            }
        }
        drop(inner);
        // The code is shown on the PC: whoever reads it there is an admin.
        self.add_session(ip, agent, None, Role::Admin, now, wall)
            .ok_or(SignInError::NoCode)
    }

    /// Another server of the cluster asks whether `typed`, typed at its own
    /// sign-in page, is the code open here. The right one is used by this; a
    /// wrong one counts as if typed here. With no code open nothing counts:
    /// the server it was typed at has counted it.
    #[must_use]
    pub fn check_for_another(&self, typed: &str, now: Instant) -> CodeCheck {
        let mut inner = self.inner();
        if paused_s(&inner, now).is_some() {
            return CodeCheck::NoneOpen;
        }
        let found = check_code(&mut inner, typed, now);
        if let CodeCheck::Wrong(left) = found {
            let _ = failed(&mut inner, now, SignInError::Wrong(left));
        }
        found
    }

    /// Signs in a device at `ip` whose code [`Lan::sign_in`] refused just
    /// now, but which another server of the cluster took as its own: that
    /// refusal no longer counts towards the pause.
    ///
    /// # Errors
    /// [`SignInError::NoCode`] only without random numbers.
    pub fn sign_in_with_anothers(
        &self,
        ip: IpAddr,
        agent: Option<&str>,
        now: Instant,
        wall: SystemTime,
    ) -> Result<String, SignInError> {
        self.inner().failed.pop_back();
        self.add_session(ip, agent, None, Role::Admin, now, wall)
            .ok_or(SignInError::NoCode)
    }

    /// A new session for a device at `ip` that signed in (with the code,
    /// or with `account`): its secret, for the cookie. `None` only if
    /// there's no randomness.
    #[must_use]
    pub fn add_session(
        &self,
        ip: IpAddr,
        agent: Option<&str>,
        account: Option<(String, Account)>,
        role: Role,
        now: Instant,
        wall: SystemTime,
    ) -> Option<String> {
        let (account, who) = account.unzip();
        let secret = random_hex(32)?;
        let id = random_hex(8)?;
        let wall_s = seconds(wall);
        let session = Session {
            id,
            hash: hash(&secret),
            agent: agent_summary(agent.unwrap_or("")),
            ip: ip.to_string(),
            created: wall_s,
            seen: wall_s,
            account,
            role,
            who,
        };
        info!(
            "window: {} at {} signed in from the network{} ({})",
            session.agent,
            session.ip,
            session
                .account
                .as_ref()
                .map_or(String::new(), |a| format!(" as {a}")),
            role.label()
        );
        let mut inner = self.inner();
        // What it was let in by may have changed meanwhile.
        inner.reviewed = None;
        let sessions = self.sessions_mut(&mut inner, wall_s);
        sessions.push(session);
        if sessions.len() > MAX_SESSIONS {
            sessions.sort_by_key(|s| s.created);
            let extra = sessions.len() - MAX_SESSIONS;
            sessions.drain(..extra);
        }
        self.save(&mut inner, now);
        Some(secret)
    }

    /// Counts an account sign-in try from `ip` (LDAP), with the same
    /// limits as codes.
    ///
    /// # Errors
    /// Too many tries from `ip`, or signing in is paused.
    pub fn account_try(&self, ip: IpAddr, now: Instant) -> Result<(), SignInError> {
        let mut inner = self.inner();
        self.sessions_mut(&mut inner, seconds(SystemTime::now()));
        count_try(&mut inner, ip, now)
    }

    /// A failed account sign-in (a wrong LDAP password, an account not
    /// let in): counts towards the pause like a wrong code.
    pub fn account_refused(&self, now: Instant) {
        let mut inner = self.inner();
        let _ = failed(&mut inner, now, SignInError::NoCode);
    }

    /// `account` signed in with `kind` (`oidc` or `ldap`), and isn't among
    /// those who may: as [`Self::account_refused`], and kept so the owner
    /// can add it with a click.
    pub fn account_not_let_in(&self, kind: &'static str, account: &str, now: Instant) {
        self.inner().not_let_in = Some((kind, account.to_owned()));
        self.account_refused(now);
    }

    // ---------- sessions ----------

    /// Holds every session against `access` and the local `accounts`, if
    /// they aren't as they last were: an account that may no longer sign in,
    /// was removed or has another password is signed out, and any other gets
    /// the role it has now. Sessions from a code stay.
    pub fn review(&self, access: &Access, accounts: &Accounts, now: Instant, wall: SystemTime) {
        let mut inner = self.inner();
        let reviewed = inner.reviewed.as_ref();
        if reviewed.is_some_and(|(a, b)| a == access && b == accounts) {
            return;
        }
        let mut changed = false;
        self.sessions_mut(&mut inner, seconds(wall))
            .retain_mut(|s| {
                let Some(label) = &s.account else {
                    return true;
                };
                if s.who.is_none() {
                    let Some(accounts) = accounts else {
                        return true; // not yet
                    };
                    s.who = Account::from_label(label, s.created, access, accounts);
                    changed = true;
                }
                let who = s.who.as_mut();
                let role = who.and_then(|who| who.role_now(s.role, access, accounts));
                let Some(role) = role else {
                    info!(
                        "window: {} at {} was signed out: {label} may no longer sign in, or its \
                     password changed",
                        s.agent, s.ip
                    );
                    changed = true;
                    return false;
                };
                if role != s.role {
                    info!("window: {label} is now {}", role.label());
                    s.role = role;
                    changed = true;
                }
                true
            });
        inner.reviewed = Some((access.clone(), accounts.clone()));
        if changed {
            self.save(&mut inner, now);
        }
    }

    /// Whether a signed-in device was last seen at `ip`.
    #[must_use]
    pub fn known(&self, ip: IpAddr, wall: SystemTime) -> bool {
        known(self.sessions_mut(&mut self.inner(), seconds(wall)), ip)
    }

    /// The session a request's `Cookie` header(s) hold, if it is current:
    /// its id. Its address and "last seen" are brought up to date.
    #[must_use]
    pub fn session(
        &self,
        cookies: &[&str],
        ip: IpAddr,
        now: Instant,
        wall: SystemTime,
    ) -> Option<String> {
        let secret = cookie_value(cookies)?;
        let wanted = hash(secret);
        let wall_s = seconds(wall);
        let mut inner = self.inner();
        let sessions = self.sessions_mut(&mut inner, wall_s);
        let session = sessions.iter_mut().find(|s| s.hash == wanted)?;
        session.seen = wall_s;
        session.ip = ip.to_string();
        let id = session.id.clone();
        let due = inner
            .seen_saved
            .is_none_or(|t| now.saturating_duration_since(t) >= SEEN_SAVE);
        if due {
            self.save(&mut inner, now);
        }
        Some(id)
    }

    /// The role of session `id` (read only if it's gone).
    #[must_use]
    pub fn role_of(&self, id: &str, wall: SystemTime) -> Role {
        let wall_s = seconds(wall);
        let mut inner = self.inner();
        self.sessions_mut(&mut inner, wall_s)
            .iter()
            .find(|s| s.id == id)
            .map_or(Role::ReadOnly, |s| s.role)
    }

    /// Whether the session `id` is still current.
    #[must_use]
    pub fn alive(&self, id: &str, wall: SystemTime) -> bool {
        let wall_s = seconds(wall);
        let mut inner = self.inner();
        self.sessions_mut(&mut inner, wall_s)
            .iter()
            .any(|s| s.id == id)
    }

    /// Ends the session `id`. `false` if there was none.
    pub fn remove(&self, id: &str, now: Instant, wall: SystemTime) -> bool {
        let wall_s = seconds(wall);
        let mut inner = self.inner();
        let sessions = self.sessions_mut(&mut inner, wall_s);
        let before = sessions.len();
        sessions.retain(|s| s.id != id);
        let removed = sessions.len() != before;
        if removed {
            info!("window: a signed-in device was removed");
            self.save(&mut inner, now);
        }
        removed
    }

    /// The current sessions.
    #[must_use]
    pub fn sessions(&self, wall: SystemTime) -> Vec<Session> {
        let wall_s = seconds(wall);
        let mut inner = self.inner();
        self.sessions_mut(&mut inner, wall_s).clone()
    }

    /// The `lan` part of the state. `local`: for this PC's window. That and
    /// an `admin`'s browser get the sessions and whether a code is open;
    /// others only what they need to show the page. `session`: the asking
    /// device's.
    #[must_use]
    pub fn json(
        &self,
        on: bool,
        local: bool,
        admin: bool,
        session: Option<&str>,
        now: Instant,
        wall: SystemTime,
    ) -> Value {
        let status = self.status();
        let urls = self.urls();
        let mut out = json!({
            "on": on,
            "running": status.running,
            "port": self.port,
            "error": status.error,
            "fingerprint": status.fingerprint,
            "urls": urls,
            "here": if local { "pc" } else { "lan" },
        });
        if !local {
            out["session"] = json!(session);
            let own = self
                .sessions(wall)
                .into_iter()
                .find(|s| Some(s.id.as_str()) == session);
            // What this browser may do: `admin`, `operator` or `read_only`.
            out["role"] = json!(own.as_ref().map_or(Role::ReadOnly, |s| s.role));
            // Whom it is signed in as, if with an account.
            out["account"] = json!(own.and_then(|s| s.account));
        }
        if local || admin {
            out["code_open_s"] = json!(self.code_open_s(now));
            out["paused_s"] = json!(self.paused_s(now));
            out["not_let_in"] = json!(self
                .inner()
                .not_let_in
                .as_ref()
                .map(|(kind, account)| json!({ "with": kind, "account": account })));
            let sessions: Vec<Value> = self
                .sessions(wall)
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "agent": s.agent,
                        "account": s.account,
                        "role": s.role.label(),
                        "ip": s.ip,
                        "signed_in": rfc3339(UNIX_EPOCH + Duration::from_secs(s.created)),
                        "last_seen": rfc3339(UNIX_EPOCH + Duration::from_secs(s.seen)),
                    })
                })
                .collect();
            out["sessions"] = json!(sessions);
        }
        out
    }

    /// The addresses other devices open the window at: one per name the
    /// certificate holds.
    #[must_use]
    pub fn urls(&self) -> Vec<String> {
        self.inner()
            .status
            .names
            .iter()
            .map(|n| format!("https://{n}:{}", self.port))
            .collect()
    }

    /// A QR code for `url`, as SVG, if it is one of [`Self::urls`] (never
    /// for other text).
    #[must_use]
    pub fn qr_svg(&self, url: &str) -> Option<String> {
        let listed = self.urls().iter().any(|u| u == url);
        listed.then(|| qr_code(url)).flatten()
    }

    /// The addresses a guest opens to play from a phone with the invite
    /// `code` ([`super::guests`]), each with its QR code as SVG.
    #[must_use]
    pub fn guest_links(&self, code: &str) -> Vec<(String, String)> {
        let links = self.urls().into_iter().filter_map(|url| {
            let link = format!("{url}/play.html#{code}");
            let svg = qr_code(&link)?;
            Some((link, svg))
        });
        links.collect()
    }

    // ---------- helpers ----------

    /// The sessions, read from the file on first use, without expired ones.
    fn sessions_mut<'a>(&self, inner: &'a mut Inner, wall_s: u64) -> &'a mut Vec<Session> {
        let sessions = inner.sessions.get_or_insert_with(|| self.read());
        sessions.retain(|s| s.created.saturating_add(SESSION_DAYS * DAY) > wall_s);
        sessions
    }

    fn read(&self) -> Vec<Session> {
        let Some(dir) = &self.dir else {
            return Vec::new();
        };
        match private_files::read_to_string(&dir.join(SESSIONS_FILE)) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!("window: {SESSIONS_FILE} can't be read ({e}); no devices are signed in");
                Vec::new()
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                warn!("window: {SESSIONS_FILE} can't be read ({e}); no devices are signed in");
                Vec::new()
            }
        }
    }

    fn save(&self, inner: &mut Inner, now: Instant) {
        inner.seen_saved = Some(now);
        let Some(dir) = &self.dir else {
            return;
        };
        let sessions = inner.sessions.as_deref().unwrap_or_default();
        let written = serde_json::to_vec_pretty(sessions)
            .map_err(io::Error::other)
            .and_then(|text| {
                private_files::create_dir(dir)?;
                private_files::write_private(&dir.join(SESSIONS_FILE), &text)
            });
        if let Err(e) = written {
            warn!("window: can't save {SESSIONS_FILE}: {e}");
        }
    }
}

/// `Set-Cookie` for a new session.
#[must_use]
pub fn session_cookie(secret: &str) -> String {
    format!(
        "{COOKIE}={secret}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        SESSION_DAYS * DAY
    )
}

/// `Set-Cookie` that ends the session cookie.
#[must_use]
pub fn cleared_cookie() -> String {
    format!("{COOKIE}=; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

/// The session secret in `Cookie` header(s), if one is there.
#[must_use]
pub fn cookie_value<'a>(cookies: &[&'a str]) -> Option<&'a str> {
    cookies
        .iter()
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE || OLD_COOKIES.contains(name))
        .map(|(_, value)| value.trim())
        .find(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether `path` (without the query) is only for this PC.
#[must_use]
pub fn local_only(path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "/api/v1/pairings/",
        "/api/v1/settings/reset",
        "/api/v1/boards/",
        "/api/v1/serial/",
        "/api/v1/computers",
        "/api/v1/accounts",
        "/api/v1/adapters",
        "/api/v1/programs",
        "/api/v1/popup",
    ];
    let lower = path.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p))
        || lower.ends_with("/play-here") // "here" is this PC, not the phone
        || lower.ends_with("/give-back")
        || lower.ends_with("/borrow")
        || lower.ends_with("/borrow/keep")
        || lower.contains("signing")
        // Link and signing keys; not the keys pressed on a PC ("sent-keys").
        || (lower.contains("key") && !lower.starts_with("/api/v1/sent-keys"))
}

/// Whether `path` signs other devices in, or shows or ends their sessions:
/// for an admin on another device too ([`role_allows`]).
fn signs_others_in(path: &str) -> bool {
    matches!(path, "/api/v1/lan/code" | "/api/v1/lan/qr.svg")
        || path.starts_with("/api/v1/lan/sessions/")
}

/// The settings sections only this PC changes: `advanced` names the firmware
/// file this PC signs and the update address, `mqtt` the broker the stored
/// password goes to.
const LOCAL_SECTIONS: &[&str] = &["advanced", "mqtt", "access"];

/// Whether a settings patch changes a section that's only for this PC.
#[must_use]
pub fn local_settings(patch: &serde_json::Value) -> bool {
    patch
        .as_object()
        .is_some_and(|sections| LOCAL_SECTIONS.iter().any(|s| sections.contains_key(*s)))
}

/// Whether another device may use `method` `path` (without the query):
/// the page's files, and the API routes this module knows, except those
/// [only on this PC](local_only). Fails closed: a path it doesn't know is
/// refused.
#[must_use]
pub fn lan_allowed(method: &str, path: &str) -> bool {
    if local_only(path) {
        return false;
    }
    if matches!(path, "/api/v1/diagnostics" | "/api/v1/lan/sign-out")
        || signs_others_in(path)
        || path.starts_with("/api/v1/guests/")
    {
        return true;
    }
    !matches!(route(method, path), Route::NotFound)
}

/// A short, harmless description of a browser from its `User-Agent`, such
/// as "Safari on iPhone". The full string is never kept.
#[must_use]
pub fn agent_summary(agent: &str) -> String {
    let has = |s: &str| agent.contains(s);
    let system = if has("iPhone") {
        "iPhone"
    } else if has("iPad") {
        "iPad"
    } else if has("Android") {
        "Android"
    } else if has("CrOS") {
        "Chromebook"
    } else if has("Windows") {
        "Windows"
    } else if has("Macintosh") || has("Mac OS X") {
        "Mac"
    } else if has("Linux") {
        "Linux"
    } else {
        ""
    };
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        "Edge"
    } else if has("SamsungBrowser/") {
        "Samsung Internet"
    } else if has("Firefox/") || has("FxiOS/") {
        "Firefox"
    } else if has("OPR/") {
        "Opera"
    } else if has("Chrome/") || has("CriOS/") {
        "Chrome"
    } else if has("Safari/") {
        "Safari"
    } else {
        ""
    };
    match (browser, system) {
        ("", "") => "A browser".into(),
        ("", s) => format!("A browser on {s}"),
        (b, "") => b.into(),
        (b, s) => format!("{b} on {s}"),
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// A QR code for `text`, as SVG.
fn qr_code(text: &str) -> Option<String> {
    let code =
        qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color<'_>>()
            .min_dimensions(160, 160)
            .quiet_zone(true)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
    )
}

/// Whether one of `sessions` was last seen at `ip`.
fn known(sessions: &[Session], ip: IpAddr) -> bool {
    let ip = ip.to_string();
    sessions.iter().any(|s| s.ip == ip)
}

/// Counts a sign-in try from `ip` (every one counts, right or wrong).
/// Strangers' tries don't pause it for an address a signed-in device has:
/// only its own count there.
///
/// # Errors
/// Too many from `ip`, or signing in is paused.
fn count_try(inner: &mut Inner, ip: IpAddr, now: Instant) -> Result<(), SignInError> {
    if inner.tries.len() >= MAX_TRACKED {
        inner
            .tries
            .retain(|_, t| now.saturating_duration_since(t.since) < IP_WINDOW);
    }
    let known = known(inner.sessions.as_deref().unwrap_or_default(), ip);
    if inner.tries.len() >= MAX_TRACKED && !inner.tries.contains_key(&ip) && !known {
        return Err(SignInError::Throttled(IP_WINDOW.as_secs()));
    }
    let tries = inner.tries.entry(ip).or_insert(Tries {
        since: now,
        count: 0,
    });
    if now.saturating_duration_since(tries.since) >= IP_WINDOW {
        *tries = Tries {
            since: now,
            count: 0,
        };
    }
    if tries.count >= IP_TRIES {
        let left = IP_WINDOW.saturating_sub(now.saturating_duration_since(tries.since));
        return Err(SignInError::Throttled(left.as_secs().max(1)));
    }
    tries.count += 1;
    if let Some(left) = paused_s(inner, now).filter(|_| !known) {
        return Err(SignInError::Paused(left));
    }
    Ok(())
}

/// Whether `typed` is the open code. The right one is used by this; a wrong
/// one takes a try, and the last try voids the code.
fn check_code(inner: &mut Inner, typed: &str, now: Instant) -> CodeCheck {
    let Some(code) = inner.code.as_mut().filter(|c| c.until > now) else {
        inner.code = None;
        return CodeCheck::NoneOpen;
    };
    let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    if same(typed.as_bytes(), code.digits.as_bytes()) {
        inner.code = None;
        return CodeCheck::Right;
    }
    code.wrong += 1;
    let left = CODE_TRIES.saturating_sub(code.wrong);
    if left == 0 {
        inner.code = None;
        warn!("window: a sign-in code was void after {CODE_TRIES} wrong tries");
    }
    CodeCheck::Wrong(left)
}

/// Seconds left of the pause, if sign-in is paused at `now`.
fn paused_s(inner: &Inner, now: Instant) -> Option<u64> {
    let left = inner.paused_until?.saturating_duration_since(now);
    (!left.is_zero()).then(|| left.as_secs().max(1))
}

/// What this PC's window and a refused code say while paused.
fn paused_text(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    format!(
        "Too many wrong sign-in codes were tried from the network. New codes can be shown again \
         in {minutes} minute{}.",
        if minutes == 1 { "" } else { "s" }
    )
}

/// Notes a failed try from any address, and pauses sign-in (voiding the
/// open code) at [`ALL_WRONG`] within [`ALL_WINDOW`]. Returns `error`, or
/// [`SignInError::Paused`] if this try paused it.
fn failed(inner: &mut Inner, now: Instant, error: SignInError) -> SignInError {
    while inner
        .failed
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= ALL_WINDOW)
    {
        inner.failed.pop_front();
    }
    inner.failed.push_back(now);
    if inner.failed.len() < ALL_WRONG {
        return error;
    }
    inner.failed.clear();
    inner.code = None;
    inner.paused_until = Some(now + PAUSE);
    warn!(
        "window: {ALL_WRONG} failed sign-in tries from the network within {} minutes; sign-in \
         is paused for {} minutes",
        ALL_WINDOW.as_secs() / 60,
        PAUSE.as_secs() / 60
    );
    SignInError::Paused(PAUSE.as_secs())
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

fn hash(secret: &str) -> String {
    hex::encode(&Sha256::digest(secret.as_bytes()))
}

fn random_hex(bytes: usize) -> Option<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).ok()?;
    let text = hex::encode(&buf);
    buf.fill(0);
    Some(text)
}

/// Six digits, each value equally likely.
fn random_code() -> Option<String> {
    loop {
        let mut buf = [0u8; 4];
        getrandom::fill(&mut buf).ok()?;
        let n = u32::from_le_bytes(buf);
        // The largest multiple of a million that fits; above it, draw again.
        if n < 4_294_000_000 {
            return Some(format!("{:06}", n % 1_000_000));
        }
    }
}

/// Compares in time that doesn't depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests;
