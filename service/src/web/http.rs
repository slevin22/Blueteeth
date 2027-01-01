//! The Blueteeth window's web server (gui-plan §1, §6): serves the page and its
//! JSON API on `127.0.0.1` only.
//!
//! Every request is checked first: its `Host` must be this server by
//! loopback address or `localhost` (which stops DNS rebinding), and an
//! `Origin`, if sent, must be this server too. The page's files need nothing
//! more (they hold no data). The API needs the window token in the
//! `X-Blueteeth-Token` header: the tray sends it, and the page sends the one
//! the tray put after the `#` of its address (`/#t=<token>`; never a
//! cookie, which every server on `127.0.0.1` would be sent). These checks
//! come before any request body is read.
//!
//! Requests are answered by [`Window::handle`], which doesn't touch the
//! network (so it's tested directly); [`start`] listens on `127.0.0.1` and
//! reads requests with [`super::front`], the same strict HTTP/1.1 reader the
//! HTTPS listener uses: a thread per connection, at most
//! [`MAX_LOCAL_CONNECTIONS`] at once ([`MAX_HANDLERS`] plus
//! [`MAX_STREAMS`] event streams) and others answered 503 (other devices'
//! event streams have places of their own, [`MAX_LAN_STREAMS`]); a request's head
//! must arrive within 15 s and its body within 30 s, idle connections close
//! after 30 s, so a local process trickling requests can't hold the window.
//!
//! Other devices on the network (docs/lan-window.md): while
//! `network.lan_window` is on, [`super::lan_tls`] serves the same window
//! over HTTPS on the port after this one, through [`Window::screen_lan`]
//! and [`Window::handle_lan`]. There the `Host` must be this PC's name or
//! LAN address on that port, the `Origin` its HTTPS origin (required for
//! anything but `GET`), and the credential is the session cookie a sign-in
//! code gives ([`super::lan`]); the window token is never accepted there,
//! and what only this PC may do is refused 403.
//!
//! On `127.0.0.1` a program of an administrator of this PC may do
//! everything; every other account's gets a limited window
//! ([`super::caller`], [`super::limited`]).

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_core::hex::parse_address;
use std::collections::HashMap;
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{info, warn};
use serde_json::{json, Value};

use super::accounts;
use super::adapters;
use super::assets;
use super::boards;
use super::caller::Caller;
use super::computers;
use super::front::{self, Conn, Limits, Side};
use super::guests;
use super::lan::{self, CodeCheck, Lan, SignInError};
use super::ldap;
use super::limited;
use super::logs::line_json;
use super::oidc;
use super::pairing::{NodeChange, Refused};
use super::quick;
use super::standing::Account;
use super::testing;
use super::time::rfc3339;
use super::token;
use super::tools;
use super::window_files;
use super::Shared;
use crate::firmware::version_text;
use crate::tunnel::keys::KeyStore;
use crate::tunnel::message::{setting, Message, WifiPassword};
use crate::updates::{self, Checker};

// =============================================================================
// Constants
// =============================================================================

/// The window's port (the tray's default).
pub const DEFAULT_PORT: u16 = 47_800;

/// Largest request body read.
pub const MAX_BODY: usize = 64 * 1024;

/// Asked of another server of the cluster, never by a window: is this the
/// sign-in code you show?
const CODE_CHECK: &str = "/api/v1/lan/code-check";

/// Longest sign-in code looked at (6 digits, and spaces).
const MAX_CODE: usize = 16;

/// The header the tray and the page send the token in.
pub const TOKEN_HEADER: &str = "X-Blueteeth-Token";

/// The token header's name before the rename to Blueteeth (docs/rename.md),
/// still taken from a tray that hasn't been restarted since.
pub const OLD_TOKEN_HEADERS: [&str; 2] = ["X-RoamBT-Token", "X-Roamba-Token"];

/// Connections for requests open at once on `127.0.0.1`.
pub const MAX_HANDLERS: usize = 32;

/// This PC's event streams open at once; more are answered 503.
pub const MAX_STREAMS: usize = 8;

/// Other devices' event streams open at once, all together: apart from
/// [`MAX_STREAMS`], so they never use up this PC's places.
pub const MAX_LAN_STREAMS: usize = 8;

/// Event streams open at once for one signed-in device: one for each of its
/// tabs, and half of all.
pub const MAX_STREAMS_PER_SESSION: usize = 4;

/// Connections open at once on `127.0.0.1`; more are answered 503.
pub const MAX_LOCAL_CONNECTIONS: usize = MAX_HANDLERS + MAX_STREAMS;

/// How often the event stream sends the state.
const STATE_INTERVAL: Duration = Duration::from_secs(1);

/// The service's version, as the page shows it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

const JSON: &str = "application/json";

/// Sent with every response.
pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("Cache-Control", "no-store"),
];

// =============================================================================
// Types
// =============================================================================

/// A request, as read from the connection.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    /// `GET`, `PATCH`, …
    pub method: String,
    /// Path and query, such as `/api/v1/log?after=3`.
    pub url: String,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// The body (up to [`MAX_BODY`]).
    pub body: Vec<u8>,
    /// The body was longer than [`MAX_BODY`].
    pub body_too_large: bool,
    /// Passed on by another server of the cluster, so never passed on
    /// again. Set only by the server-to-server path, never from a socket.
    pub passed_on: bool,
}

/// A complete response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type`, if there is a body.
    pub content_type: Option<&'static str>,
    /// Headers beyond the security ones.
    pub headers: Vec<(&'static str, String)>,
    /// The body.
    pub body: Vec<u8>,
}

/// What to do with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Send this.
    Answer(Answer),
    /// Start a server-sent event stream.
    Events,
}

/// Whether a request may have changed what the state shows, so that the
/// state kept for up to a second must be built again. Not a `GET`, not one
/// that was refused, and not the two that only report or ask and come
/// several times a second or every 2 s for as long as a tray runs: the
/// tray's list of programs and a window listening for a device's buttons.
/// Each rebuild holds the lock input reports need.
fn changes_state(method: &str, path: &str, reply: &Reply) -> bool {
    if method == "GET" {
        return false;
    }
    if matches!(reply, Reply::Answer(answer) if answer.status >= 400) {
        return false;
    }
    !(path == "/api/v1/programs"
        || (path.starts_with("/api/v1/devices/") && path.ends_with("/buttons")))
}

/// Where a request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// One of the page's files.
    Asset(&'static assets::Asset),
    /// `GET /api/v1/status`.
    Status,
    /// `GET /api/v1/state`.
    State,
    /// `PATCH /api/v1/devices/<address>`, with the address in capitals.
    PatchDevice(String),
    /// `GET /api/v1/settings`.
    GetSettings,
    /// `PATCH /api/v1/settings`.
    PatchSettings,
    /// `GET /api/v1/log?after=<seq>`.
    Log(u64),
    /// `GET /api/v1/logs`: the daily log files, by date.
    LogDays,
    /// `GET /api/v1/logs/<date>?from=<byte>`: part of one.
    LogDay(String, u64),
    /// `GET /api/v1/events`.
    Events,
    /// `GET /api/v1/signal?device=<address>`: a device's signal over the
    /// last ten minutes, with the address in capitals (`None` if missing or
    /// not an address).
    Signal(Option<String>),
    /// `POST /api/v1/nodes/<serial>/wifi`: join a Wi-Fi network.
    SetNodeWifi(String),
    /// `DELETE /api/v1/nodes/<serial>/wifi`: forget it.
    ForgetNodeWifi(String),
    /// `POST /api/v1/nodes/<serial>/wifi/scan`: look for Wi-Fi networks.
    ScanNodeWifi(String),
    /// `POST /api/v1/nodes/<serial>/wifi/change`: one node of a change.
    ChangeNodeWifi(String),
    /// `PATCH /api/v1/nodes/<serial>/look`: its icon and colour. In the
    /// shared settings, so never passed on.
    NodeLook(String),
    /// `POST /api/v1/wifi/change`: several nodes at once.
    ChangeWifi,
    /// `POST /api/v1/rebalance`: look now for nodes to move.
    Rebalance,
    /// `POST /api/v1/wifi/saved`.
    SaveWifi,
    /// `DELETE /api/v1/wifi/saved`.
    ForgetSavedWifi,
    /// `POST /api/v1/nodes/<serial>/wifi/phone`: the name and password of the
    /// network it opens to be set up from a phone. Not a `GET`, which every
    /// role may send: only an administrator may see it.
    NodeSetupNetwork(String),
    /// `POST /api/v1/nodes/<serial>/update`: install the service's firmware.
    UpdateNode(String),
    /// `POST /api/v1/nodes/<serial>/borrow`: take it from the server that
    /// holds it, update it here and give it back.
    BorrowNode(String),
    /// `POST /api/v1/nodes/<serial>/bluetooth`: turn its Bluetooth on or off.
    SetNodeBluetooth(String),
    /// `POST /api/v1/boards/<drive>/flash`: install Blueteeth on a board in
    /// boot mode (the drive ID in capitals).
    FlashBoard(String),
    /// `POST /api/v1/serial/flash`: install Blueteeth on an ESP32 board on a
    /// USB-serial port (`{"port", "board"}`).
    FlashSerial,
    /// `POST /api/v1/devices/<address>/forget`: unpair it everywhere.
    ForgetDevice(String),
    /// `DELETE /api/v1/forgotten/<address>`: drop the settings kept for a
    /// forgotten device.
    DropForgotten(String),
    /// `POST /api/v1/upgrade`: look for a new version of Blueteeth, and
    /// upgrade this server to it. The body is ignored.
    Upgrade,
    /// `POST /api/v1/upgrade/all`: every server of the cluster.
    UpgradeAll,
    /// `GET /api/v1/adapters`: this PC's own Bluetooth adapters (the
    /// software node), only on this PC.
    Adapters,
    /// `POST /api/v1/adapters/<key>/use`: run one as a software node.
    UseAdapter(String),
    /// `POST /api/v1/adapters/<key>/remove` (`{"give_back": bool}`): stop
    /// using it as a node, and maybe give it back to Windows.
    RemoveAdapter(String),
    /// `POST /api/v1/adapters/<key>/start`, `/stop`, `/restart`: its node's
    /// program, kept set up.
    AdapterAction(String, &'static str),
    /// `POST /api/v1/devices/<address>/reconnect`: unplug its virtual USB
    /// device and plug a fresh one in; Bluetooth stays connected.
    ReconnectDevice(String),
    /// `POST /api/v1/devices/<address>/buttons`: listen to it for a quick
    /// switch's buttons ([`super::quick`]).
    DeviceButtons(String),
    /// `POST /api/v1/rooms` ([`super::places`]).
    AddRoom,
    /// `POST /api/v1/automations` ([`super::automations`]).
    AddAutomation,
    /// `PATCH /api/v1/automations/<id>`.
    PatchAutomation(String),
    /// `DELETE /api/v1/automations/<id>`.
    RemoveAutomation(String),
    /// `POST /api/v1/automations/try`.
    TryAutomation,
    /// `POST /api/v1/automations/asks/<id>`.
    AnswerAutomation(String),
    /// `POST /api/v1/programs`, from this PC's tray.
    ReportPrograms,
    /// `GET /api/v1/popup[?after=<n>]` ([`super::popup`]).
    Popup(Option<u64>),
    /// `POST /api/v1/programs/<PC>`.
    ListPrograms(String),
    /// `POST /api/v1/coverage` ([`super::coverage`]).
    AddSpot,
    /// `DELETE /api/v1/coverage/<id>`, or all of them.
    RemoveSpot(Option<String>),
    /// `POST /api/v1/button-profiles` ([`super::buttons`]).
    AddButtons,
    /// `PATCH /api/v1/button-profiles/<id>`.
    PatchButtons(String),
    /// `DELETE /api/v1/button-profiles/<id>`.
    RemoveButtons(String),
    /// `POST /api/v1/console-presets` ([`super::console_presets`]).
    AddConsolePreset,
    /// `PATCH /api/v1/console-presets/<id>`.
    PatchConsolePreset(String),
    /// `POST /api/v1/console-presets/<id>/reset`.
    ResetConsolePreset(String),
    /// `DELETE /api/v1/console-presets/<id>`.
    RemoveConsolePreset(String),
    /// `POST /api/v1/rooms/order`.
    OrderRooms,
    /// `POST /api/v1/nodes/<serial>/solo`.
    SoloNode(String),
    /// `POST /api/v1/rooms/place`.
    PlaceInRoom,
    /// `PATCH /api/v1/rooms/<id>`.
    PatchRoom(String),
    /// `DELETE /api/v1/rooms/<id>`.
    RemoveRoom(String),
    /// `POST /api/v1/quick-switches`.
    AddQuickSwitch,
    /// `PATCH /api/v1/quick-switches/<id>`.
    PatchQuickSwitch(String),
    /// `DELETE /api/v1/quick-switches/<id>`.
    RemoveQuickSwitch(String),
    /// `POST /api/v1/quick-switches/<id>/run`.
    RunQuickSwitch(String),
    /// `POST /api/v1/devices/<address>/play-here`: "Steal device", from the
    /// computer it plays on to this one ([`super::plays`]).
    PlayHere(String),
    /// `POST /api/v1/switch2-wake` `{"node"}`: wakes the Switch 2 that node
    /// is plugged into ([`super::console_wake`]).
    WakeSwitch2,
    /// `GET /api/v1/capture?after=<number>&log=<number>` ([`super::capture`]).
    Capture(u64, u64),
    /// `POST /api/v1/capture` `{"seconds"}`: starts one, or stops it (0).
    StartCapture,
    /// `GET /api/v1/radio?node=<serial>&after=<number>`: what a node's
    /// radio heard and carried, each second after that one; keeps it reporting.
    Radio(String, u64),
    /// `POST /api/v1/devices/<address>/borrow`: that, for as long as the
    /// Test page says it's open.
    Borrow(String),
    /// `POST /api/v1/devices/<address>/borrow/keep`: it is.
    KeepLoan(String),
    /// `POST /api/v1/devices/<address>/give-back`: undoes that.
    GiveBack(String),
    /// `POST /api/v1/devices/<address>/node` `{"node"}`: connect it through
    /// that node (`super::through`).
    ConnectThrough(String),
    /// `POST /api/v1/devices/<address>/reconnect-bluetooth`: have its node
    /// drop the Bluetooth link so it connects again.
    ReconnectBluetooth(String),
    /// `POST /api/v1/devices/<address>/disconnect-bluetooth`: have its node
    /// drop the Bluetooth link, leaving it asleep.
    DisconnectBluetooth(String),
    /// `POST /api/v1/devices/<address>/identify`: rumble it briefly and
    /// flash its lights ([`super::devtools`]).
    IdentifyDevice(String),
    /// `GET /api/v1/devices/<address>/diagnose`: its live facts.
    DiagnoseDevice(String),
    /// `GET …/diagnose/keys`: the same with the keys held, asked by another
    /// server for an admin. A path of its own, which servers before 0.9.0
    /// never pass on: a query they would, from anybody.
    DiagnoseKeys(String),
    /// `POST /api/v1/scan`: look for devices to pair.
    StartScan,
    /// `DELETE /api/v1/scan`: stop looking.
    StopScan,
    /// Drops what the search found.
    ClearScan,
    /// `POST /api/v1/pair`: pair a device the scan found.
    Pair,
    /// `DELETE /api/v1/pair`: clear a finished pairing, or reject a prompt.
    DismissPair,
    /// `POST /api/v1/pair/input`: answer a passkey prompt.
    PairInput,
    /// `POST /api/v1/nodes/<serial>/settings`: room name, signal
    /// correction and the node's own settings.
    NodeSettings(String),
    /// `POST /api/v1/nodes/<serial>/identify`: blink its light.
    IdentifyNode(String),
    /// `POST /api/v1/nodes/<serial>/restart`.
    RestartNode(String),
    /// `POST /api/v1/nodes/<serial>/identity`: give it the shared identity.
    NodeIdentity(String),
    /// `POST /api/v1/nodes/<serial>/forget`: remove the node from the whole
    /// cluster ([`super::node_removal`]).
    ForgetNode(String),
    /// A known path with the wrong method.
    WrongMethod,
    /// Nothing here.
    NotFound,
}

/// What a request that may be passed on to another server is about.
enum About<'a> {
    /// A node, by serial.
    Node(&'a str),
    /// A device's Bluetooth link: its node's holder runs it, and
    /// [`Shared::drop_bluetooth`] asks there, for each half of a pair.
    Link,
    /// A device, by address: the server it plays on runs it.
    Played(&'a str),
}

/// The node or device `route` acts on, if it's one a window passes on to
/// the server holding the node (clusters); `None` for everything else.
fn passed_on_about(route: &Route) -> Option<About<'_>> {
    match route {
        Route::SetNodeWifi(s)
        | Route::ForgetNodeWifi(s)
        | Route::ScanNodeWifi(s)
        | Route::ChangeNodeWifi(s)
        | Route::NodeSetupNetwork(s)
        | Route::UpdateNode(s)
        | Route::SetNodeBluetooth(s)
        | Route::NodeSettings(s)
        | Route::IdentifyNode(s)
        | Route::RestartNode(s)
        | Route::NodeIdentity(s)
        | Route::ForgetNode(s)
        | Route::Radio(s, _) => Some(About::Node(s)),
        Route::ReconnectBluetooth(_) | Route::DisconnectBluetooth(_) => Some(About::Link),
        Route::ReconnectDevice(a) | Route::IdentifyDevice(a) => Some(About::Played(a)),
        _ => None,
    }
}

/// The state's `service`: what this service is, and whether it can attach
/// devices.
pub(super) fn service_json(started: SystemTime) -> Value {
    json!({
        "version": VERSION,
        "usbip": crate::attach_driver::ready(),
        "system": crate::attach_driver::SYSTEM,
        "started": rfc3339(started),
        "role": crate::role::current().word(),
    })
}

/// What an account that isn't among those who may sign in is told.
fn not_let_in(account: &str, allowed: &[String]) -> String {
    let why = if allowed.is_empty() {
        "Nobody can yet: \"Who may sign in\" is empty. Its owner can add this account"
    } else {
        "Its owner can let this account in"
    };
    format!("{account} can't open Blueteeth. {why} under Settings → Sign-in on the PC.")
}

/// A small page for the end of an account sign-in (the browser arrives
/// here from the provider): `text`, and with `session` its cookie and a
/// move on to the window. A page, not a redirect, so the browser counts
/// the next load as this site's own and sends the `SameSite=Strict`
/// cookie.
fn sign_in_page(status: u16, text: &str, session: Option<&str>) -> Answer {
    let text: String = text
        .chars()
        .map(|c| match c {
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '&' => "&amp;".to_owned(),
            '"' => "&quot;".to_owned(),
            c => c.to_string(),
        })
        .collect();
    let refresh = if session.is_some() {
        r#"<meta http-equiv="refresh" content="0;url=/">"#
    } else {
        ""
    };
    let body = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">{refresh}\
         <title>Blueteeth</title></head><body>\
         <p>{text}</p><p><a href=\"/\">Open Blueteeth</a></p></body></html>"
    );
    let mut headers = vec![("Cache-Control", "no-store".to_owned())];
    if let Some(secret) = session {
        headers.push(("Set-Cookie", lan::session_cookie(secret)));
    }
    Answer {
        status,
        content_type: Some("text/html; charset=utf-8"),
        headers,
        body: body.into_bytes(),
    }
}

/// The `Cookie` headers.
fn cookies(headers: &[(String, String)]) -> Vec<&str> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("Cookie"))
        .map(|(_, v)| v.as_str())
        .collect()
}

/// What a sign-in over the limits is told, and the seconds to wait.
fn too_many_tries(refused: &SignInError) -> (u64, String) {
    let seconds = match refused {
        SignInError::Throttled(s) | SignInError::Paused(s) => *s,
        _ => 60,
    };
    let minutes = seconds.div_ceil(60);
    let text = format!(
        "Too many tries. Try again in {minutes} minute{}.",
        if minutes == 1 { "" } else { "s" }
    );
    (seconds, text)
}

/// What a client's window answers a change (`crate::role`).
pub const CLIENT_ONLY_SHOWS: &str =
    "This PC is a Blueteeth client: change things from one of the cluster's servers";

/// What a client's window may do besides looking (`crate::role`): join a
/// cluster, leave it, sign out, and identify a device (a short rumble,
/// passed on to the server whose node holds it). Its tray says which programs
/// run there, and answers automations' questions (passed on to the server
/// that asks). Node actions other servers pass on
/// don't come this way (they come through `forwarded`).
#[must_use]
pub fn client_may_ask(method: &str, path: &str) -> bool {
    matches!(method, "GET" | "HEAD")
        || !path.starts_with("/api/")
        || (method == "POST"
            && matches!(
                path,
                "/api/v1/computers"
                    | "/api/v1/computers/leave"
                    | "/api/v1/lan/sign-out"
                    | "/api/v1/programs"
            ))
        || (method == "POST" && (is_identify_device(path) || is_answer(path)))
        // Guests play on the PC whose window invites them.
        || path.starts_with("/api/v1/guests/")
}

/// The `network` settings of this computer that a request changes, if any.
fn network_change(path: &str, body: &[u8], own_id: &str) -> Option<Value> {
    let body = || serde_json::from_slice::<Value>(body).ok();
    match path {
        "/api/v1/settings" => Some(body()?.get_mut("network")?.take()),
        "/api/v1/computers/settings" => {
            let change = body()?;
            let here = ["this", "default", own_id].contains(&change["server"].as_str()?);
            let field = change["path"].as_str()?.strip_prefix("network/")?;
            here.then(|| json!({ field: change["value"] }))
        }
        _ => None,
    }
}

/// What a guest's phone asks, without being signed in.
fn is_guests(path: &str) -> bool {
    matches!(path, guests::INPUT | guests::JOIN | guests::LEAVE)
}

/// `/api/v1/automations/asks/<id>`.
fn is_answer(path: &str) -> bool {
    path.strip_prefix("/api/v1/automations/asks/")
        .is_some_and(quick::valid_id)
}

/// `/api/v1/devices/<address>/identify`.
fn is_identify_device(path: &str) -> bool {
    path.strip_prefix("/api/v1/devices/")
        .and_then(|rest| rest.strip_suffix("/identify"))
        .is_some_and(|address| parse_address(address).is_some())
}

/// The tray sends the open window to a page: `{"route"}`
/// ([`Shared::send_window`]).
const GO: &str = "/api/v1/go";

/// The page without the token asks here for it (its Refresh on "Open
/// Blueteeth from the tray icon", owner, 2026-12-17): only by `POST`, with
/// an `Origin` that is this window's own (a browser always sends it on a
/// `POST`), and `Host` checked as always; never over the network. The
/// token file is readable by every user of this PC, so this gives a local
/// program nothing new; a web page elsewhere can't ask. Never the
/// administrators' token.
const TOKEN_FOR_PAGE: &str = "/api/v1/reopen";

/// The window's request handler.
#[derive(Clone)]
pub struct Window {
    shared: Arc<Shared>,
    tokens: Tokens,
    port: u16,
    /// This PC's event streams open now.
    streams: Arc<AtomicUsize>,
    /// Other devices' event streams open now.
    lan_streams: Arc<AtomicUsize>,
    /// The same, by session.
    session_streams: Places<String>,
    /// Other devices on the network: sign-ins and sessions.
    lan: Arc<Lan>,
    /// The once-a-day look for new versions of Blueteeth.
    updates: Arc<Checker>,
    /// Account sign-ins under way (`docs/sign-in.md`).
    oidc: Arc<super::oidc::Oidc>,
}

/// The window's tokens on this PC ([`token`]).
#[derive(Clone)]
pub struct Tokens {
    /// The administrators': full control, whoever sends it.
    pub administrators: String,
    /// The one everyone signed in to this PC may read: what it opens goes by
    /// whose program sends it.
    pub everyone: String,
}

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asker {
    /// An administrator of this PC (`127.0.0.1`, by the account of the
    /// program that asks or the administrators' token), or another server of
    /// the cluster: full control.
    Pc,
    /// Another account of this PC (`127.0.0.1`), or one that can't be told:
    /// a limited window ([`lan::Role::Limited`]).
    PcLimited,
    /// Another device on the network, signed in with this session.
    Lan(String),
}

/// One of at most so many places, given back when dropped.
#[derive(Debug)]
pub struct Slot(Arc<AtomicUsize>);

/// At most so many places for each key (an address, a session).
#[derive(Debug, Clone)]
pub struct Places<K: Eq + Hash>(Arc<Mutex<HashMap<K, usize>>>);

/// One of a key's [`Places`], given back when dropped.
#[derive(Debug)]
pub struct Place<K: Eq + Hash> {
    places: Places<K>,
    key: K,
}

// =============================================================================
// Public API
// =============================================================================

/// Starts the web server on `127.0.0.1:<port>` in its own thread.
///
/// # Errors
/// If the port can't be opened.
pub fn start(shared: Arc<Shared>, tokens: Tokens, port: u16) -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    if let Err(e) = boards::watch(shared.clone()) {
        warn!("window: can't look for boards in boot mode: {e}");
    }
    let lan = Arc::new(Lan::new(KeyStore::default_dir(), lan_port(port)));
    let window = Arc::new(Window::with_lan(shared, tokens, port, lan));
    if let Err(e) = super::lan_tls::supervise(window.clone()) {
        warn!("window: can't watch \"Open this window from other PCs, phones and tablets\": {e}");
    }
    if let Some(path) = &window.shared.config_path {
        let file = path.with_file_name(crate::upgrade::FILE);
        window.shared.upgrades().load(file);
    }
    let settings = window.shared.clone();
    let looked = window.updates.spawn(move || {
        let config = settings.config();
        let s = &config.settings;
        let url = crate::updates::address(&s.advanced.update_url, &s.general.update_channel);
        (s.general.check_updates, url.to_owned())
    });
    if let Err(e) = looked {
        warn!("window: can't look for new versions of Blueteeth: {e}");
    }
    serve_local(window, listener, front::LIMITS)
}

/// Serves `listener` (bound on `127.0.0.1`) for `window` with `limits`,
/// on its own thread, for the life of the service.
///
/// # Errors
/// If the thread can't be started.
pub fn serve_local(window: Arc<Window>, listener: TcpListener, limits: Limits) -> io::Result<()> {
    thread::Builder::new()
        .name("window".into())
        .spawn(move || {
            let open = Arc::new(AtomicUsize::new(0));
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(e) => {
                        warn!("window: accept failed: {e}");
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                let Some(slot) = Slot::take(&open, MAX_LOCAL_CONNECTIONS) else {
                    busy(stream);
                    continue;
                };
                let window = window.clone();
                let spawned =
                    thread::Builder::new()
                        .name("window request".into())
                        .spawn(move || {
                            if let Err(e) = local_connection(&window, stream, limits) {
                                log::debug!("window: {e}");
                            }
                            drop(slot);
                        });
                if let Err(e) = spawned {
                    warn!("window: can't start a request thread: {e}");
                }
            }
        })?;
    Ok(())
}

impl Tokens {
    /// `administrators` as theirs, with a new one for everyone.
    #[must_use]
    pub fn with(administrators: String) -> Self {
        Self {
            administrators,
            everyone: token::generate(),
        }
    }
}

impl Slot {
    /// A place if fewer than `max` are taken.
    #[must_use]
    pub fn take(count: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let mut taken = count.load(Ordering::Acquire);
        loop {
            if taken >= max {
                return None;
            }
            match count.compare_exchange_weak(taken, taken + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(Self(count.clone())),
                Err(now) => taken = now,
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl<K: Eq + Hash> Default for Places<K> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }
}

impl<K: Eq + Hash + Clone> Places<K> {
    /// A place for `key` if it has fewer than `max` taken.
    #[must_use]
    pub fn take(&self, key: K, max: usize) -> Option<Place<K>> {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = taken.get(&key).copied().unwrap_or(0);
        if count >= max {
            return None;
        }
        taken.insert(key.clone(), count + 1);
        drop(taken);
        Some(Place {
            places: self.clone(),
            key,
        })
    }
}

impl<K: Eq + Hash> Drop for Place<K> {
    fn drop(&mut self) {
        let mut taken = self.places.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = taken.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                taken.remove(&self.key);
            }
        }
    }
}

impl Window {
    /// A handler for the server on `port`, accepting `token` as the
    /// administrators'. Sign-ins from other devices are kept in memory only.
    #[must_use]
    pub fn new(shared: Arc<Shared>, token: String, port: u16) -> Self {
        let lan = Arc::new(Lan::new(None, lan_port(port)));
        Self::with_lan(shared, Tokens::with(token), port, lan)
    }

    /// A handler with `lan` for other devices' sign-ins.
    #[must_use]
    pub fn with_lan(shared: Arc<Shared>, tokens: Tokens, port: u16, lan: Arc<Lan>) -> Self {
        let window = Self {
            shared,
            tokens,
            port,
            streams: Arc::new(AtomicUsize::new(0)),
            lan_streams: Arc::new(AtomicUsize::new(0)),
            session_streams: Places::default(),
            lan,
            updates: Arc::new(Checker::new(updates::release_keys())),
            oidc: Arc::new(super::oidc::Oidc::default()),
        };
        // Clusters: requests other servers pass on for the nodes this one
        // holds run here, as if asked in this window.
        let me = window.clone();
        window.shared.computers().set_forwarded(Arc::new(
            move |from_client, method, path, body| {
                if from_client {
                    me.forwarded_by_client(method, path, body)
                } else {
                    me.forwarded(method, path, body)
                }
            },
        ));
        window
    }

    /// Runs a request a client passed on: only what its own window does with
    /// devices and questions of other servers ([`client_may_ask`]). It
    /// manages nothing here, and isn't told what is typed.
    fn forwarded_by_client(&self, method: &str, path: &str, body: Vec<u8>) -> (u16, Vec<u8>) {
        match route(method, path) {
            Route::IdentifyDevice(_)
            | Route::AnswerAutomation(_)
            | Route::Signal(Some(_))
            | Route::DiagnoseDevice(_) => self.forwarded(method, path, body),
            // What 0.9.4 asks: the same without the keys held.
            Route::DiagnoseKeys(address) => {
                let path = format!("/api/v1/devices/{address}/diagnose");
                self.forwarded(method, &path, body)
            }
            _ => {
                warn!("window: refused {method} {path} passed on from a client");
                (
                    403,
                    br#"{"error":"only a server of the cluster may do this"}"#.to_vec(),
                )
            }
        }
    }

    /// Runs a request another server passed on (clusters): already checked
    /// there; never passed on again.
    fn forwarded(&self, method: &str, path: &str, body: Vec<u8>) -> (u16, Vec<u8>) {
        // A sign-in code typed at that server: only servers may ask
        // ([`Self::forwarded_by_client`]), and no window can.
        if (method, path) == ("POST", CODE_CHECK) {
            return self.code_check(&body);
        }
        // Only the node, device and adapter actions a window passes on:
        // another server can't use this to change anything else here.
        let pairing = matches!(
            route(method, path),
            Route::StartScan
                | Route::StopScan
                | Route::ClearScan
                | Route::Pair
                | Route::PairInput
                | Route::DismissPair
        );
        // Listening, and reading its controls, are for the computer the device
        // plays on, not its node's.
        let buttons = matches!(
            route(method, path),
            Route::DeviceButtons(_)
                | Route::DiagnoseDevice(_)
                | Route::DiagnoseKeys(_)
                | Route::AnswerAutomation(_)
                | Route::ListPrograms(_)
        );
        // This PC's own adapters, for the cluster's servers only
        // ([`Self::forwarded_by_client`]).
        let adapters = matches!(
            route(method, path),
            Route::Adapters
                | Route::UseAdapter(_)
                | Route::RemoveAdapter(_)
                | Route::AdapterAction(..)
        );
        // How well this server's nodes hear a device.
        let signal = matches!(route(method, path), Route::Signal(Some(_)));
        // Its log and diagnostics, for the cluster's servers only (the same).
        let logs = about_logs(method, path);
        // Upgrading this server, for the cluster's servers only (the same).
        let upgrade = matches!(route(method, path), Route::Upgrade);
        // Waking a console, which any server's nodes may be near.
        let wake = matches!(route(method, path), Route::WakeSwitch2);
        if passed_on_about(&route(method, path)).is_none()
            && !pairing
            && !buttons
            && !adapters
            && !signal
            && !logs
            && !upgrade
            && !wake
        {
            warn!(
                "window: refused {method} {path} passed on from another server: not a node action"
            );
            return (
                403,
                br#"{"error":"only node actions are passed on"}"#.to_vec(),
            );
        }
        let request = Incoming {
            method: method.to_owned(),
            url: path.to_owned(),
            headers: Vec::new(),
            body_too_large: body.len() > MAX_BODY,
            body,
            passed_on: true,
        };
        match self.dispatch(&request, &Asker::Pc) {
            Reply::Answer(answer) => (answer.status, answer.body),
            Reply::Events => (400, br#"{"error":"not here"}"#.to_vec()),
        }
    }

    /// What an upgrade does with the manifest it finds: the daily check
    /// knows it too, while that is on.
    fn found(&self) -> crate::upgrade::Found {
        let (updates, shared) = (self.updates.clone(), self.shared.clone());
        Box::new(move |url, manifest| {
            if shared.config().settings.general.check_updates {
                updates.found(url, manifest.clone(), Instant::now());
            }
        })
    }

    /// [`CODE_CHECK`] `{"code"}` from another server: `{"right", "left"}`,
    /// `left` null while no code is open here.
    fn code_check(&self, body: &[u8]) -> (u16, Vec<u8>) {
        let body: Value = serde_json::from_slice(body).unwrap_or_default();
        let Some(typed) = body["code"].as_str().filter(|c| c.len() <= MAX_CODE) else {
            return (400, br#"{"error":"no code"}"#.to_vec());
        };
        let found = self.lan.check_for_another(typed, Instant::now());
        let (right, left) = match found {
            CodeCheck::Right => {
                info!("window: the sign-in code was used at another server of the cluster");
                (true, None)
            }
            CodeCheck::Wrong(left) => (false, Some(left)),
            CodeCheck::NoneOpen => (false, None),
        };
        let answer = json!({ "right": right, "left": left });
        (200, answer.to_string().into_bytes())
    }

    /// Whether `typed` is a sign-in code another server of the cluster
    /// shows, all asked at once. That server has then used it.
    fn code_elsewhere(&self, typed: &str) -> CodeCheck {
        let hub = self.shared.computers();
        let body = json!({ "code": typed }).to_string();
        let ask = |id: &str| {
            // A server before 0.6.3 refuses, as it does what it doesn't know.
            let (status, answer) = hub
                .forward_request(id, "POST", CODE_CHECK, body.as_bytes())
                .ok()?;
            let answer: Value = serde_json::from_slice(&answer).ok()?;
            (status == 200).then_some(answer)
        };
        let answers: Vec<Value> = std::thread::scope(|scope| {
            let asked: Vec<_> = hub
                .other_servers()
                .into_iter()
                .filter_map(|id| {
                    std::thread::Builder::new()
                        .name("sign-in-code".into())
                        .spawn_scoped(scope, move || ask(&id))
                        .ok()
                })
                .collect();
            asked
                .into_iter()
                .filter_map(|t| t.join().ok().flatten())
                .collect()
        });
        if answers.iter().any(|a| a["right"] == true) {
            return CodeCheck::Right;
        }
        answers
            .iter()
            .filter_map(|a| a["left"].as_u64())
            .filter_map(|left| u8::try_from(left).ok())
            .max()
            .map_or(CodeCheck::NoneOpen, CodeCheck::Wrong)
    }

    /// The other server to pass `route` on to: it's about a node (or a
    /// device's node) another server holds and this one doesn't.
    fn holder_elsewhere(&self, route: &Route) -> Option<String> {
        match passed_on_about(route)? {
            About::Node(serial) => self.shared.node_elsewhere(serial),
            About::Link => None,
            About::Played(address) => self.shared.played_elsewhere(address),
        }
    }

    /// The log, log files or diagnostics of another server, asked for with
    /// `server=<id>`: it's asked, and answers as it does in its own window.
    /// `None` if `request` is about this one.
    fn other_servers_log(&self, request: &Incoming) -> Option<Answer> {
        if !about_logs(&request.method, &request.url) {
            return None;
        }
        let (path, query) = request.url.split_once('?')?;
        let id = query_param(query, "server")?;
        let hub = self.shared.computers();
        if id == hub.own_id() {
            return None;
        }
        if !crate::computers::is_computer_id(id) {
            return Some(error(404, "there is no such server"));
        }
        let rest: Vec<&str> = query
            .split('&')
            .filter(|p| !p.starts_with("server="))
            .collect();
        let path = format!("{path}?{}", rest.join("&"));
        Some(
            match hub.forward_request(id, &request.method, &path, &request.body) {
                // Up to 0.9.1 a server passes on nothing about its log.
                Ok((403, said)) if String::from_utf8_lossy(&said).contains("only node actions") => {
                    let name = hub.name_of(id).unwrap_or_else(|| id.to_owned());
                    error(
                        409,
                        &format!("{name} needs Blueteeth 0.9.2 or later for this"),
                    )
                }
                Ok((status, body)) => Answer {
                    status,
                    content_type: Some("application/json"),
                    headers: Vec::new(),
                    body,
                },
                Err(why) => error(502, &why),
            },
        )
    }

    /// The service's shared state.
    #[must_use]
    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Other devices' sign-ins and sessions.
    #[must_use]
    pub fn lan(&self) -> &Arc<Lan> {
        &self.lan
    }

    /// The checks made on a request from another device before its body
    /// is read: `Host`, `Origin` (needed for anything but `GET`), the
    /// session cookie (except to sign in) and whether it may do this. The
    /// session's id if it passes (`None` for the page's files and signing
    /// in).
    ///
    /// # Errors
    /// The answer that refuses it.
    pub fn screen_lan(&self, request: &Incoming, peer: IpAddr) -> Result<Option<String>, Answer> {
        let header = |name: &str| header(&request.headers, name);
        let origin = header("Origin");
        let reads = matches!(request.method.as_str(), "GET" | "HEAD");
        if !self.lan.host_ok(header("Host"))
            || !self.lan.origin_ok(origin)
            || (!reads && origin.is_none())
        {
            return Err(error(403, "not allowed from here"));
        }
        let path = path_of(&request.url);
        if !path.starts_with("/api/") {
            return Ok(None);
        }
        if lan::local_only(path) {
            return Err(error(403, lan::ONLY_HERE));
        }
        if path == SIGN_IN
            || path == oidc::START
            || path == oidc::BACK
            || path == accounts::SIGN_IN
            || is_guests(path)
        {
            return Ok(None);
        }
        let cookies = cookies(&request.headers);
        self.review_sessions();
        let Some(id) = self
            .lan
            .session(&cookies, peer, Instant::now(), SystemTime::now())
        else {
            return Err(json_answer(
                401,
                &json!({
                    "error": "Sign in with the code shown on the PC",
                    "sign_in": true,
                    "accounts": self.accounts(),
                }),
            ));
        };
        if !lan::lan_allowed(&request.method, path) {
            return Err(error(403, lan::ONLY_HERE));
        }
        let role = self.lan.role_of(&id, SystemTime::now());
        if !lan::role_allows(role, &request.method, path) {
            return Err(error(403, lan::role_refusal(role)));
        }
        Ok(Some(id))
    }

    /// Signs out the devices whose account may no longer sign in, and gives
    /// the others the role it has now ([`Lan::review`]).
    fn review_sessions(&self) {
        let access = self.shared.config().settings.access.clone();
        let computers = self.shared.computers();
        let accounts = computers.accounts_ready().then(|| computers.accounts());
        let (now, wall) = (Instant::now(), SystemTime::now());
        self.lan.review(&access, &accounts, now, wall);
    }

    /// The account sign-ins the sign-in page offers: `[{label, start}]`.
    fn accounts(&self) -> Value {
        let access = self.shared.config().settings.access.clone();
        let mut accounts = Vec::new();
        if access.oidc.on {
            accounts.push(json!({ "label": access.oidc.label(), "start": oidc::START }));
        }
        if access.local.on || access.ldap.on {
            let label = if access.ldap.on && !access.local.on {
                access.ldap.label()
            } else {
                "Sign in with a user name".to_owned()
            };
            accounts.push(json!({ "label": label, "form": self::accounts::SIGN_IN }));
        }
        Value::Array(accounts)
    }

    /// `POST /api/v1/lan/password/sign-in` `{"user", "password"}`: a
    /// session if a local account (`accounts`) or, failing that, the LDAP
    /// directory takes them, and the user is let in.
    fn password_sign_in(&self, request: &Incoming, peer: IpAddr) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SignIn {
            user: String,
            password: String,
        }
        let access = self.shared.config().settings.access.clone();
        if !access.local.on && !access.ldap.on {
            return error(404, "not found");
        }
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        let Ok(SignIn { user, password }) = serde_json::from_slice::<SignIn>(&request.body) else {
            return error(400, "send {\"user\": \"…\", \"password\": \"…\"}");
        };
        let password = zeroize::Zeroizing::new(password);
        let user = user.trim().to_owned();
        if !ldap::user_ok(&user) || !ldap::password_ok(&password) {
            return error(400, "Type your user name and password.");
        }
        let now = Instant::now();
        if let Err(refused) = self.lan.account_try(peer, now) {
            let (seconds, text) = too_many_tries(&refused);
            let mut answer = error(429, &text);
            answer.headers.push(("Retry-After", seconds.to_string()));
            return answer;
        }
        let wrong = || {
            self.lan.account_refused(now);
            error(403, "That user name or password isn't right.")
        };
        // A local account first: its name is taken, whatever LDAP says.
        let local = accounts::user_key(&user).and_then(|key| {
            self.shared
                .computers()
                .accounts()
                .into_iter()
                .find(|(name, _)| *name == key)
        });
        let (account, role) = if let Some((name, item)) = local.filter(|_| access.local.on) {
            if !accounts::check(Some(&item), &password) {
                return wrong();
            }
            let role = access
                .roles
                .role_for(&|list| oidc::allowed(list, &name, &[]));
            (Account::local(&name, &item), role)
        } else if access.ldap.on {
            let settings = &access.ldap;
            let name = settings.name.trim().to_owned();
            let groups =
                match ldap::sign_in(settings, &user, &password, access.roles.names_groups()) {
                    Ok(groups) => groups,
                    Err(ldap::LdapError::Wrong) => return wrong(),
                    Err(ldap::LdapError::Failed(why)) => {
                        warn!("window: can't sign {user} in with {name}: {why}");
                        return error(502, &format!("Couldn't ask {name}: {why}."));
                    }
                };
            let bind = settings.bind_name(&user);
            if !ldap::allowed(&settings.allowed, &user, &bind, &groups) {
                warn!("window: {user} signed in with {name} but isn't let in (Settings → Sign-in)");
                self.lan.account_not_let_in("ldap", &user, now);
                return error(403, &not_let_in(&user, &settings.allowed));
            }
            let role = access
                .roles
                .role_for(&|list| ldap::allowed(list, &user, &bind, &groups));
            (Account::ldap(&user, groups, &access), role)
        } else {
            // No such account: as long as a real check, so it doesn't show.
            let _ = accounts::check(None, &password);
            return wrong();
        };
        drop(password);
        let agent = header(&request.headers, "User-Agent");
        match self
            .lan
            .add_session(peer, agent, Some(account), role, now, SystemTime::now())
        {
            Some(secret) => {
                let mut answer = ok(&json!({ "signed_in": true }));
                answer
                    .headers
                    .push(("Set-Cookie", lan::session_cookie(&secret)));
                answer
            }
            None => error(500, "Couldn't make a session."),
        }
    }

    /// `/api/v1/accounts` (this PC only): the local sign-in accounts.
    /// `GET` lists them, `POST {"user", "password"}` adds one or changes
    /// its password, `DELETE /api/v1/accounts/<user>` removes one.
    fn accounts_answer(&self, method: &str, path: &str, asker: &Asker) -> Option<Answer> {
        let rest = path.strip_prefix(accounts::API)?;
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        if *asker != Asker::Pc {
            return Some(error(403, lan::ONLY_HERE));
        }
        let computers = self.shared.computers();
        let list = |computers: &crate::computers::Computers| {
            let accounts: Vec<Value> = computers
                .accounts()
                .into_iter()
                .map(|(user, item)| json!({ "user": user, "created": item.get("created") }))
                .collect();
            json!({ "accounts": accounts })
        };
        Some(match (method, rest) {
            ("GET", "") => ok(&list(computers)),
            ("DELETE", user) if user.len() > 1 => {
                let Some(key) =
                    percent_decode(&user[1..]).and_then(|user| accounts::user_key(&user))
                else {
                    return Some(error(404, "No such account"));
                };
                if !computers.accounts().iter().any(|(name, _)| *name == key) {
                    return Some(error(404, "No such account"));
                }
                computers.set_account(&key, None);
                info!("window: the sign-in account {key} was removed");
                ok(&list(computers))
            }
            _ => error(405, "method not allowed"),
        })
    }

    /// `POST /api/v1/accounts`: adds an account or changes its password.
    fn account_set(&self, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Set {
            user: String,
            password: String,
        }
        let Ok(Set { user, password }) = serde_json::from_slice::<Set>(body) else {
            return error(400, "send {\"user\": \"…\", \"password\": \"…\"}");
        };
        let password = zeroize::Zeroizing::new(password);
        let Some(key) = accounts::user_key(&user) else {
            return error(
                400,
                "A user name is 1 to 64 letters, digits, dots, dashes, underscores or @.",
            );
        };
        if let Some(problem) = accounts::password_problem(&password) {
            return error(400, problem);
        }
        let computers = self.shared.computers();
        if !computers.accounts_ready() {
            return error(
                503,
                "Accounts can't be kept yet: the service is still starting.",
            );
        }
        let existing = computers.accounts();
        let known = existing.iter().any(|(name, _)| *name == key);
        if !known && existing.len() >= accounts::MAX_ACCOUNTS {
            return error(409, "At most 64 accounts");
        }
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let Some(item) = accounts::make(&password, created) else {
            return error(500, "no randomness");
        };
        computers.set_account(&key, Some(item));
        info!(
            "window: the sign-in account {key} was {}",
            if known {
                "given a new password"
            } else {
                "added"
            }
        );
        ok(&json!({ "user": key, "added": !known }))
    }

    /// `GET /api/v1/lan/oidc/start`: off to the provider. Counts as a sign-in
    /// try from `peer`, and `back` takes only what this gave out, so one
    /// device can't keep the provider busy or have signing in paused.
    fn oidc_start(&self, request: &Incoming, peer: IpAddr) -> Answer {
        let settings = self.shared.config().settings.access.oidc.clone();
        if !settings.on || request.method != "GET" {
            return error(404, "not found");
        }
        if let Err(refused) = self.lan.account_try(peer, Instant::now()) {
            let (seconds, text) = too_many_tries(&refused);
            let mut answer = sign_in_page(429, &text, None);
            answer.headers.push(("Retry-After", seconds.to_string()));
            return answer;
        }
        // Host was checked against the certificate's names (screen_lan).
        let Some(host) = header(&request.headers, "Host") else {
            return error(400, "no Host");
        };
        let redirect = format!("https://{host}{}", oidc::BACK);
        let groups = self.shared.config().settings.access.roles.names_groups();
        let started = oidc::fetch_discovery(&settings.issuer).and_then(|discovery| {
            self.oidc
                .start(&settings, discovery, &redirect, groups, Instant::now())
        });
        match started {
            Ok((url, state)) => Answer {
                status: 302,
                content_type: None,
                headers: vec![
                    ("Location", url),
                    ("Cache-Control", "no-store".into()),
                    ("Set-Cookie", oidc::state_cookie(&state)),
                ],
                body: Vec::new(),
            },
            Err(why) => {
                warn!(
                    "window: can't start a sign-in with {}: {why}",
                    settings.name
                );
                sign_in_page(
                    502,
                    &format!("Couldn't reach {}: {why}.", settings.name),
                    None,
                )
            }
        }
    }

    /// `GET /api/v1/lan/oidc/back`: the provider sent the browser back.
    fn oidc_back(&self, request: &Incoming, peer: IpAddr) -> Answer {
        let access = self.shared.config().settings.access.clone();
        let settings = &access.oidc;
        if !settings.on || request.method != "GET" {
            return error(404, "not found");
        }
        let now = Instant::now();
        let query = |name| oidc::query_value(&request.url, name);
        if let Some(said) = query("error") {
            let said: String = said.chars().filter(|c| !c.is_control()).take(120).collect();
            return sign_in_page(403, &format!("{} said: {said}.", settings.name), None);
        }
        let state = query("state").unwrap_or_default();
        if !oidc::started_here(&cookies(&request.headers), &state) {
            return sign_in_page(
                400,
                "This sign-in wasn't started in this browser, or has expired. Start again.",
                None,
            );
        }
        let pending = self.oidc.take(&state, now);
        let (Some(pending), Some(code)) = (pending, query("code")) else {
            return sign_in_page(
                400,
                "This sign-in has expired or was used. Start again.",
                None,
            );
        };
        let now_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let answer = match oidc::exchange(&settings.client_id, &code, &pending) {
            Ok(answer) => Ok(answer),
            Err(oidc::ExchangeError::Refused(why)) => Err(why),
            Err(oidc::ExchangeError::Failed(why)) => {
                // Not the person's doing: it doesn't count as a wrong try.
                warn!("window: can't sign in with {}: {why}", settings.name);
                let text = format!("Couldn't reach {}: {why}.", settings.name);
                return sign_in_page(502, &text, None);
            }
        };
        let signed = answer
            .and_then(|answer| oidc::account_from(&answer, &settings.client_id, &pending, now_s));
        let signed = match signed {
            Ok(found) => found,
            Err(why) => {
                warn!(
                    "window: a sign-in with {} was refused: {why}",
                    settings.name
                );
                self.lan.account_refused(now);
                return sign_in_page(403, &format!("Couldn't sign in: {why}."), None);
            }
        };
        let unverified = signed.only_unverified_is_allowed(&settings.allowed);
        let oidc::SignedIn {
            account, groups, ..
        } = signed;
        if !oidc::allowed(&settings.allowed, &account, &groups) {
            warn!(
                "window: {account} signed in with {} but isn't let in (Settings → Sign-in)",
                settings.name
            );
            self.lan.account_not_let_in("oidc", &account, now);
            if unverified {
                let text = format!("Couldn't sign in: {}.", oidc::UNVERIFIED_EMAIL);
                return sign_in_page(403, &text, None);
            }
            return sign_in_page(403, &not_let_in(&account, &settings.allowed), None);
        }
        let role = access
            .roles
            .role_for(&|list| oidc::allowed(list, &account, &groups));
        let account = Account::oidc(&account, groups, &access);
        let agent = header(&request.headers, "User-Agent");
        match self
            .lan
            .add_session(peer, agent, Some(account), role, now, SystemTime::now())
        {
            Some(secret) => {
                let mut page = sign_in_page(200, "Signed in. Opening Blueteeth…", Some(&secret));
                let done = ("Set-Cookie", oidc::cleared_state_cookie());
                page.headers.push(done);
                page
            }
            None => sign_in_page(500, "Couldn't make a session.", None),
        }
    }

    /// Answers one request from another device (`peer`) on the network.
    #[must_use]
    pub fn handle_lan(&self, request: &Incoming, peer: IpAddr) -> Reply {
        let session = match self.screen_lan(request, peer) {
            Ok(session) => session,
            Err(answer) => return Reply::Answer(answer),
        };
        if request.body_too_large {
            return Reply::Answer(error(413, "request too large"));
        }
        let path = path_of(&request.url);
        if path == SIGN_IN {
            return Reply::Answer(self.sign_in(request, peer));
        }
        if path == oidc::START {
            return Reply::Answer(self.oidc_start(request, peer));
        }
        if path == oidc::BACK {
            return Reply::Answer(self.oidc_back(request, peer));
        }
        if path == accounts::SIGN_IN {
            return Reply::Answer(self.password_sign_in(request, peer));
        }
        if is_guests(path) {
            return Reply::Answer(self.guest(request));
        }
        if crate::role::is_client() && !client_may_ask(&request.method, path) {
            return Reply::Answer(error(403, CLIENT_ONLY_SHOWS));
        }
        if let Some(fields) = network_change(path, &request.body, &self.shared.computers().own_id())
        {
            if let Err(why) = self.shared.keeps_in(peer, &fields) {
                return Reply::Answer(error(why.status, &why.text));
            }
        }
        match session {
            Some(id) => self.dispatch(request, &Asker::Lan(id)),
            None => self.dispatch(request, &Asker::Pc).only_files(),
        }
    }

    /// The checks made before a request's body is read: `Host`, `Origin`
    /// and, for the API, the token and whether who asks may do this.
    /// `administrator` says whether it's a program of an administrator of
    /// this PC ([`super::caller::Caller`]); it's asked only when it counts.
    ///
    /// # Errors
    /// The answer that refuses it.
    pub fn screen(
        &self,
        request: &Incoming,
        administrator: &dyn Fn() -> bool,
    ) -> Result<Asker, Answer> {
        let header = |name: &str| header(&request.headers, name);
        if !host_ok(header("Host"), self.port)
            || !origin_ok(header("Origin"), self.port)
            || !fetch_site_ok(header("Sec-Fetch-Site"))
        {
            return Err(error(403, "not allowed from here"));
        }
        let path = path_of(&request.url);
        if !path.starts_with("/api/") || path == TOKEN_FOR_PAGE {
            return Ok(Asker::PcLimited); // the page's files, which are no secret
        }
        let token = page_token(&request.headers);
        if token.is_some_and(|t| token::matches(t, &self.tokens.administrators)) {
            return Ok(Asker::Pc);
        }
        // Without a token always limited: a program has to have looked for
        // this window to get more.
        if token.is_some_and(|t| token::matches(t, &self.tokens.everyone)) {
            if administrator() {
                return Ok(Asker::Pc);
            }
        } else if self.shared.config().settings.advanced.tray_only {
            return Err(error(401, "open Blueteeth from the tray icon"));
        }
        if !lan::role_allows(lan::Role::Limited, &request.method, path) {
            return Err(error(403, lan::role_refusal(lan::Role::Limited)));
        }
        Ok(Asker::PcLimited)
    }

    /// A place for one more event stream of this PC's, if fewer than
    /// [`MAX_STREAMS`] are open.
    #[must_use]
    pub fn stream_slot(&self) -> Option<Slot> {
        Slot::take(&self.streams, MAX_STREAMS)
    }

    /// A place for one more event stream of the signed-in device `session`,
    /// if it has fewer than [`MAX_STREAMS_PER_SESSION`] and other devices
    /// together fewer than [`MAX_LAN_STREAMS`].
    #[must_use]
    pub fn lan_stream_slot(&self, session: &str) -> Option<(Place<String>, Slot)> {
        let own = self
            .session_streams
            .take(session.to_owned(), MAX_STREAMS_PER_SESSION)?;
        Some((own, Slot::take(&self.lan_streams, MAX_LAN_STREAMS)?))
    }

    /// Answers one request from a program nothing is known of but what it
    /// sends.
    #[must_use]
    pub fn handle(&self, request: &Incoming) -> Reply {
        self.handle_from(request, &|| false)
    }

    /// [`Self::handle_with`] from an account that isn't known.
    #[must_use]
    pub fn handle_from(&self, request: &Incoming, administrator: &dyn Fn() -> bool) -> Reply {
        self.handle_with(request, administrator, &|| None)
    }

    /// Answers one request from this PC; `administrator` as for
    /// [`Self::screen`], `sid`: the account's.
    #[must_use]
    pub fn handle_with(
        &self,
        request: &Incoming,
        administrator: &dyn Fn() -> bool,
        sid: &dyn Fn() -> Option<String>,
    ) -> Reply {
        let asker = match self.screen(request, administrator) {
            Ok(asker) => asker,
            Err(answer) => return Reply::Answer(answer),
        };
        let path = path_of(&request.url);
        if path == SIGN_IN {
            return Reply::Answer(error(404, "not found")); // only over the network
        }
        if path == TOKEN_FOR_PAGE {
            return Reply::Answer(self.token_for_page(request));
        }
        if crate::role::is_client() && !client_may_ask(&request.method, path) {
            return Reply::Answer(error(403, CLIENT_ONLY_SHOWS));
        }
        if path == GO && request.method == "POST" {
            let asked: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let route = asked["route"].as_str().unwrap_or("/");
            return Reply::Answer(if asker == Asker::Pc && self.shared.send_window(route) {
                ok(&json!({}))
            } else {
                error(400, "send one of the window's pages")
            });
        }
        if path == window_files::API {
            return Reply::Answer(if asker != Asker::Pc {
                error(403, lan::role_refusal(lan::Role::Limited))
            } else if request.method == "POST" {
                let done = self.shared.window_files_asked(&request.body, sid);
                refusable(done, 200)
            } else {
                error(405, "use POST")
            });
        }
        if let Some(answer) = self.file_from_folder(request) {
            return Reply::Answer(answer);
        }
        self.dispatch(request, &asker)
    }

    /// One of the page's files from the folder the window's files are taken
    /// from, if it's on. Only for this PC: other devices never get here.
    fn file_from_folder(&self, request: &Incoming) -> Option<Answer> {
        let Route::Asset(asset) = route(&request.method, &request.url) else {
            return None;
        };
        let query = request.url.split_once('?').map_or("", |(_, query)| query);
        if asset.path == "/index.html" && query.split('&').any(|q| q == "built-in") {
            self.shared.pause_window_files();
        }
        Some(match self.shared.window_file(asset.path)? {
            Ok(body) => Answer {
                status: 200,
                content_type: Some(asset.content_type),
                headers: vec![("Cache-Control", "no-store".into())],
                body,
            },
            Err(e) => {
                warn!("window: can't read {} from its folder: {e}", asset.path);
                error(404, "not in the folder the window's files are taken from")
            }
        })
    }

    /// Answers a request that passed its checks.
    fn dispatch(&self, request: &Incoming, asker: &Asker) -> Reply {
        let reply = self.answer(request, asker);
        if changes_state(&request.method, path_of(&request.url), &reply) {
            // Whatever it did, no stream shows the state from before it.
            self.shared.state_changed();
        }
        reply
    }

    fn answer(&self, request: &Incoming, asker: &Asker) -> Reply {
        let path = path_of(&request.url);
        let route = route(&request.method, &request.url);
        if request.body_too_large {
            return Reply::Answer(error(413, "request too large"));
        }
        if *asker == Asker::PcLimited && !limited::allows(&request.method, path, &request.body) {
            return Reply::Answer(error(403, lan::role_refusal(lan::Role::Limited)));
        }
        if let Some(answer) = self.lan_answer(&request.method, &request.url, asker) {
            return Reply::Answer(answer);
        }
        if let Some(answer) = self.guests_answer(request, asker) {
            return Reply::Answer(answer);
        }
        if path == accounts::API && request.method == "POST" && matches!(asker, Asker::Pc) {
            return Reply::Answer(self.account_set(&request.body));
        }
        if let Some(answer) = self.accounts_answer(&request.method, path, asker) {
            return Reply::Answer(answer);
        }
        let passed_on = request.passed_on;
        if !passed_on {
            if let Some(answer) = self.other_servers_log(request) {
                return Reply::Answer(answer);
            }
            if let Some(id) = self.holder_elsewhere(&route) {
                let answer = self.shared.computers().forward_request(
                    &id,
                    &request.method,
                    &request.url,
                    &request.body,
                );
                return Reply::Answer(match answer {
                    Ok((status, body)) => {
                        // A removal is also done here, so this server's own
                        // part doesn't wait for the marker to come back (and
                        // a holder that can't write it, a client, is covered).
                        if let (Route::ForgetNode(serial), 200) = (&route, status) {
                            self.shared.forget_node(serial);
                        }
                        Answer {
                            status,
                            content_type: Some("application/json"),
                            headers: Vec::new(),
                            body,
                        }
                    }
                    Err(why) => error(502, &why),
                });
            }
        }
        if let Some(answer) =
            crate::mqtt::web::answer(&self.shared, &request.method, path, &request.body)
        {
            return Reply::Answer(answer);
        }
        if let Some(answer) = tools::answer(&self.shared, &request.method, path, &request.body) {
            return Reply::Answer(answer);
        }
        if let Some(answer) = computers::answer(&self.shared, &request.method, path, &request.body)
        {
            return Reply::Answer(answer);
        }
        Reply::Answer(match route {
            Route::Asset(asset) => asset_answer(asset, &request.headers),
            Route::Status => {
                let mut status = self.shared.status_json();
                // The tray then leaves out what it couldn't do.
                status["limited"] = json!(*asker == Asker::PcLimited);
                ok(&status)
            }
            // Up to a second old, unless something was changed through the
            // window since (see `changes_state`): the tray asks every 2 s.
            Route::State => ok(&self.recent_state_for(asker)),
            Route::PatchDevice(address) => self.patch_device(&address, &request.body),
            Route::GetSettings => {
                let settings = json!(self.shared.config().settings);
                ok(&match self.role(asker) {
                    lan::Role::Admin => settings,
                    _ => limited::settings(settings),
                })
            }
            Route::PatchSettings => self.patch_settings(&request.body, asker),
            Route::LogDays => {
                let days = self.shared.logs.days();
                let days = days
                    .iter()
                    .map(|(date, bytes)| json!({ "date": date, "bytes": bytes }));
                ok(&json!({ "days": days.collect::<Vec<_>>() }))
            }
            Route::LogDay(date, from) => match self.shared.logs.day_part(&date, from) {
                Some((text, next)) => ok(&json!({ "text": text, "next": next })),
                None => error(404, "there is no log file for that day"),
            },
            Route::Log(after) => {
                let last = self.shared.logs.last_seq();
                let lines = self.shared.logs.after(after);
                let config = self.shared.config();
                let lines: Vec<Value> = lines.iter().map(|l| line_json(l, &config)).collect();
                // `last` below `after`: the service has started again since.
                ok(&json!({ "lines": lines, "last": last }))
            }
            Route::Events => return Reply::Events,
            Route::Signal(Some(address)) => self.signal(&address, passed_on),
            Route::Radio(node, after) => self.radio(&node, after),
            Route::Capture(after, log) => {
                ok(&self.shared.capture_json(after, log, SystemTime::now()))
            }
            Route::WakeSwitch2 => {
                self.quick_edit(&request.body, |s, b| s.wake_switch2_asked(b, passed_on))
            }
            Route::StartCapture => {
                let seconds = serde_json::from_slice::<Value>(&request.body)
                    .ok()
                    .and_then(|b| b["seconds"].as_u64())
                    .and_then(|s| u16::try_from(s).ok());
                match seconds {
                    Some(seconds) if seconds <= super::capture::MAX_SECONDS => {
                        self.shared.capture_start(seconds, SystemTime::now());
                        ok(&json!({}))
                    }
                    _ => error(400, "give the seconds, 0 to 3600"),
                }
            }
            Route::Signal(None) => error(400, "give the device: ?device=AA:BB:CC:DD:EE:FF"),
            Route::SetNodeWifi(serial) => self.set_node_wifi(&serial, &request.body),
            Route::ForgetNodeWifi(serial) => self.send_wifi(
                &serial,
                Message::WifiSetup {
                    ssid: Vec::new(),
                    password: WifiPassword::new(Vec::new()),
                },
                "forget its Wi-Fi network",
            ),
            Route::ScanNodeWifi(serial) => match self.shared.send_wifi_scan(&serial) {
                Ok(()) => {
                    info!("window: asked node {serial} to scan for Wi-Fi networks");
                    json_answer(202, &json!({ "scanning": true }))
                }
                Err(e) => error(409, &e.to_string()),
            },
            Route::NodeLook(serial) => {
                refusable(self.shared.set_node_look(&serial, &request.body), 200)
            }
            Route::ChangeNodeWifi(serial) => {
                refusable(self.shared.change_node_wifi(&serial, &request.body), 202)
            }
            Route::ChangeWifi => refusable(Shared::change_wifi(&self.shared, &request.body), 202),
            Route::Rebalance => refusable(self.shared.rebalance_now(), 202),
            Route::SaveWifi => refusable(self.shared.save_wifi(&request.body), 200),
            Route::ForgetSavedWifi => refusable(self.shared.forget_saved_wifi(), 200),
            Route::NodeSetupNetwork(serial) => self.node_setup_network(&serial),
            Route::UpdateNode(serial) => self.update_node(&serial, &request.body),
            Route::BorrowNode(serial) => refusable(self.shared.borrow_node(&serial), 202),
            Route::SetNodeBluetooth(serial) => self.set_node_bluetooth(&serial, &request.body),
            Route::FlashBoard(drive) => {
                match boards::start_flash_request(&self.shared, &drive, &request.body) {
                    Ok(version) => json_answer(
                        202,
                        &json!({ "flashing": true, "drive": drive, "version": version_text(version) }),
                    ),
                    Err(e) => error(409, &e.to_string()),
                }
            }
            Route::Upgrade => match self.shared.start_upgrade(self.found()) {
                Ok(id) => ok(&json!({ "upgrade": id })),
                Err(why) => error(409, &why),
            },
            Route::UpgradeAll => match self.shared.start_upgrade_all(self.found()) {
                Ok(()) => ok(&json!({ "started": true })),
                Err(why) => error(409, &why),
            },
            Route::Adapters => json_answer(200, &adapters::page_json()),
            Route::UseAdapter(key) => match adapters::start_use(&key) {
                Ok(()) => json_answer(202, &json!({ "working": true })),
                Err(e) => error(409, &e),
            },
            Route::RemoveAdapter(key) => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                match adapters::start_remove(&self.shared, &key, &body) {
                    Ok(()) => json_answer(202, &json!({ "working": true })),
                    Err(e) => error(409, &e),
                }
            }
            Route::AdapterAction(key, action) => {
                let done = match action {
                    "start" => adapters::set_running(&key, true),
                    "stop" => adapters::set_running(&key, false),
                    _ => adapters::restart(&key),
                };
                match done {
                    Ok(()) => json_answer(202, &json!({ "working": true })),
                    Err(e) => error(409, &e),
                }
            }
            Route::FlashSerial => {
                match super::serial_flash::start_serial_flash_request(&self.shared, &request.body) {
                    Ok((port, version)) => json_answer(
                        202,
                        &json!({ "flashing": true, "port": port, "version": version_text(version) }),
                    ),
                    Err(e) => error(409, &e),
                }
            }
            Route::ForgetDevice(address) => match crate::hex::address(&address) {
                Some(bytes) => {
                    // `{"completely": true}` also drops its kept settings.
                    let completely = serde_json::from_slice::<Value>(&request.body)
                        .ok()
                        .and_then(|v| v["completely"].as_bool())
                        .unwrap_or(false);
                    ok(&self.shared.forget_whole(bytes, completely))
                }
                None => error(404, "not found"),
            },
            Route::DropForgotten(address) => {
                if self.shared.drop_forgotten_settings(&address) {
                    ok(&json!({ "removed": true }))
                } else {
                    error(404, "nothing is kept for that device")
                }
            }
            Route::ReconnectDevice(address) => refusable(self.shared.reconnect(&address), 202),
            Route::DeviceButtons(address) => {
                self.device_buttons(&address, &request.body, passed_on)
            }
            Route::AddRoom => self.quick_edit(&request.body, |s, b| s.add_room(b)),
            Route::AddAutomation => self.quick_edit(&request.body, |s, b| s.add_automation(b)),
            Route::PatchAutomation(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_automation(&id, b))
            }
            Route::RemoveAutomation(id) => refusable(self.shared.remove_automation(&id), 200),
            Route::TryAutomation => self.quick_edit(&request.body, |s, b| s.try_automation(b)),
            Route::AnswerAutomation(id) => self.quick_edit(&request.body, |s, b| {
                s.answer_automation(&id, b["yes"] == true, passed_on)
            }),
            Route::ReportPrograms => {
                self.quick_edit(&request.body, |s, b| Ok(s.programs_reported(b)))
            }
            Route::Popup(after) => {
                let mut next = self.shared.popup_after(after);
                if *asker != Asker::Pc {
                    if let Some(next) = next.as_object_mut() {
                        next.remove("folder"); // an administrator's
                    }
                }
                ok(&next)
            }
            Route::ListPrograms(id) => self.list_programs(&id, passed_on),
            Route::AddSpot => self.quick_edit(&request.body, |s, b| s.add_spot(b)),
            Route::RemoveSpot(id) => refusable(self.shared.remove_spot(id.as_deref()), 200),
            Route::AddButtons => self.quick_edit(&request.body, |s, b| s.add_button_profile(b)),
            Route::PatchButtons(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_button_profile(&id, b))
            }
            Route::RemoveButtons(id) => refusable(self.shared.remove_button_profile(&id), 200),
            Route::AddConsolePreset => {
                self.quick_edit(&request.body, |s, b| s.add_console_preset(b))
            }
            Route::PatchConsolePreset(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_console_preset(&id, b))
            }
            Route::ResetConsolePreset(id) => refusable(self.shared.reset_console_preset(&id), 200),
            Route::RemoveConsolePreset(id) => {
                refusable(self.shared.remove_console_preset(&id), 200)
            }
            Route::SoloNode(serial) => {
                self.quick_edit(&request.body, |s, b| s.solo_node(&serial, b))
            }
            Route::OrderRooms => self.quick_edit(&request.body, |s, b| s.order_rooms(b)),
            Route::PlaceInRoom => self.quick_edit(&request.body, |s, b| s.place_in_room(b)),
            Route::PatchRoom(id) => self.quick_edit(&request.body, |s, b| s.patch_room(&id, b)),
            Route::RemoveRoom(id) => refusable(self.shared.remove_room(&id), 200),
            Route::AddQuickSwitch => self.quick_edit(&request.body, |s, b| s.add_quick_switch(b)),
            Route::PatchQuickSwitch(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_quick_switch(&id, b))
            }
            Route::RemoveQuickSwitch(id) => refusable(self.shared.remove_quick_switch(&id), 200),
            Route::RunQuickSwitch(id) => refusable(self.shared.run_quick_switch(&id), 200),
            Route::PlayHere(address) => refusable(self.shared.play_here(&address), 200),
            Route::Borrow(address) => refusable(self.shared.borrow_device(&address), 200),
            Route::KeepLoan(address) => refusable(self.shared.keep_loan(&address), 200),
            Route::GiveBack(address) => refusable(self.shared.give_back(&address), 200),
            Route::ConnectThrough(address) => self.quick_edit(&request.body, |shared, body| {
                shared.connect_through(&address, body)
            }),
            Route::ReconnectBluetooth(address) if !passed_on => {
                refusable(self.shared.drop_bluetooth(&address, true), 202)
            }
            Route::DisconnectBluetooth(address) if !passed_on => {
                refusable(self.shared.drop_bluetooth(&address, false), 202)
            }
            Route::ReconnectBluetooth(address) => {
                refusable(self.shared.reconnect_bluetooth(&address), 202)
            }
            Route::DisconnectBluetooth(address) => {
                refusable(self.shared.disconnect_bluetooth(&address), 202)
            }
            Route::IdentifyDevice(address) => refusable(self.shared.identify_device(&address), 202),
            Route::DiagnoseDevice(address) if passed_on => {
                let facts = self.shared.diagnose(&address);
                refusable(facts.map(|f| testing::shown(f, false)), 200)
            }
            Route::DiagnoseDevice(address) => self.diagnose_device(&address, asker),
            Route::DiagnoseKeys(address) if passed_on => {
                refusable(self.shared.diagnose(&address), 200)
            }
            Route::DiagnoseKeys(_) => error(404, "not found"),
            Route::StartScan => self.start_scan(&request.body, passed_on),
            Route::StopScan => self.stop_scan(passed_on),
            Route::ClearScan => self.clear_scan(passed_on),
            Route::Pair => self.pair(&request.body, passed_on),
            Route::DismissPair => self.dismiss_pair(passed_on),
            Route::PairInput => self.pair_input(&request.body, passed_on),
            Route::NodeSettings(serial) => self.node_settings(&serial, &request.body),
            Route::IdentifyNode(serial) => {
                #[derive(serde::Deserialize, Default)]
                struct Identify {
                    seconds: Option<u8>,
                }
                let Ok(body) = optional_body::<Identify>(&request.body) else {
                    return Reply::Answer(error(400, "send {\"seconds\": 1 to 30} or nothing"));
                };
                refusable(
                    self.shared
                        .node_action(&serial, setting::IDENTIFY, body.seconds),
                    202,
                )
            }
            Route::RestartNode(serial) => refusable(
                self.shared.node_action(&serial, setting::RESTART, None),
                202,
            ),
            Route::NodeIdentity(serial) => refusable(self.shared.use_shared_identity(&serial), 202),
            Route::ForgetNode(serial) => refusable(self.shared.remove_node(&serial), 200),
            Route::WrongMethod => error(405, "method not allowed"),
            Route::NotFound => error(404, "not found"),
        })
    }

    /// `GET /api/v1/state`, as this PC sees it.
    #[must_use]
    pub fn state_json(&self) -> Value {
        self.state_json_for(&Asker::Pc)
    }

    /// `GET /api/v1/state` for `asker`: only this PC and an admin's browser
    /// are shown the signed-in devices and whether a sign-in code is open.
    #[must_use]
    pub fn state_json_for(&self, asker: &Asker) -> Value {
        self.for_asker(&self.shared.state_now(), asker)
    }

    /// The state for `asker`'s event stream, which sends it about once a
    /// second.
    fn recent_state_for(&self, asker: &Asker) -> Value {
        self.for_asker(&self.shared.recent_state(), asker)
    }

    /// The state everyone shares, with what depends on this window or on who
    /// asks. Only here does it get the sign-ins, which another device sees
    /// only as an admin.
    fn for_asker(&self, common: &Value, asker: &Asker) -> Value {
        self.review_sessions();
        let mut state = common.clone();
        state["service"] = service_json(self.shared.started);
        if matches!(asker, Asker::Pc | Asker::PcLimited) {
            state["service"]["window_files"] = self.shared.window_files_json();
            state["service"]["go"] = self.shared.sent_window();
        }
        let (looking, on) = {
            let config = self.shared.config();
            let settings = &config.settings;
            (settings.general.check_updates, settings.network.lan_window)
        };
        state["update"] = self.updates.json(looking, &self.shared.update_url());
        state["update"]["upgrade"] = self.shared.upgrades().json();
        state["wifi_quiet"] = self.shared.wifi_quiet().json();
        let role = self.role(asker);
        if role == lan::Role::Limited {
            return limited::state(&state);
        }
        let session = match asker {
            Asker::Pc | Asker::PcLimited => None,
            Asker::Lan(id) => Some(id.as_str()),
        };
        state["coverage"] = self.shared.coverage_json();
        state["guests"] = self.shared.guests().json(Instant::now());
        let admin = role == lan::Role::Admin;
        if !admin {
            limited::without_networks(&mut state);
        } else {
            state["node_wifi"] = self.shared.node_wifi_json(&state["nodes"]);
            state["reach"] = self.shared.reach_json();
            state["rebalance"] = self.shared.rebalance_json();
        }
        state["lan"] = self.lan.json(
            on,
            *asker == Asker::Pc,
            admin,
            session,
            Instant::now(),
            SystemTime::now(),
        );
        state
    }

    /// What `asker` may do.
    fn role(&self, asker: &Asker) -> lan::Role {
        match asker {
            Asker::Pc => lan::Role::Admin,
            Asker::PcLimited => lan::Role::Limited,
            Asker::Lan(id) => self.lan.role_of(id, SystemTime::now()),
        }
    }

    /// What a guest's phone asks ([`super::guests`]): its code or key is in
    /// the body, and it's nobody signed in.
    fn guest(&self, request: &Incoming) -> Answer {
        #[derive(serde::Deserialize)]
        struct Join {
            code: String,
            #[serde(default)]
            name: String,
        }
        #[derive(serde::Deserialize)]
        struct Leave {
            key: String,
        }
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        let (guests, now) = (self.shared.guests(), Instant::now());
        let body = request.body.as_slice();
        let answer = match path_of(&request.url) {
            guests::INPUT => serde_json::from_slice(body)
                .map(|input: guests::Input| refusable(guests.input(&input, now), 200)),
            guests::JOIN => serde_json::from_slice(body).map(|join: Join| {
                let agent = header(&request.headers, "User-Agent").unwrap_or_default();
                let agent = lan::agent_summary(agent);
                let joined = guests.join(&join.code, &join.name, agent, now);
                self.shared.state_changed();
                let said = joined.map(|j| json!({ "key": j.key, "keyboard": j.keyboard }));
                refusable(said, 200)
            }),
            _ => serde_json::from_slice(body).map(|leave: Leave| {
                guests.leave(&leave.key);
                self.shared.state_changed();
                ok(&json!({}))
            }),
        };
        answer.unwrap_or_else(|_| error(400, "not understood"))
    }

    /// `/api/v1/guests/…`: inviting guests and sending them away. Who may is
    /// checked before ([`lan::role_allows`]).
    fn guests_answer(&self, request: &Incoming, asker: &Asker) -> Option<Answer> {
        #[derive(serde::Deserialize, Default)]
        #[serde(default)]
        struct Invite {
            /// Guests may type and use the mouse.
            keyboard: bool,
        }
        let rest = path_of(&request.url).strip_prefix("/api/v1/guests/")?;
        let guests = self.shared.guests();
        Some(match (request.method.as_str(), rest) {
            ("POST", "invite") => {
                let Ok(Invite { keyboard }) = optional_body(&request.body) else {
                    return Some(error(400, "not understood"));
                };
                if keyboard && self.role(asker) != lan::Role::Admin {
                    return Some(error(403, "Only an admin can let guests type"));
                }
                if !self.lan.status().running {
                    return Some(error(
                        409,
                        "This window isn't open to phones. Turn it on under Network, Remote access.",
                    ));
                }
                let invite = guests.invite(keyboard, Instant::now()).map(|code: String| {
                    let links = self.lan.guest_links(&code).into_iter();
                    let links = links.map(|(url, qr)| json!({ "url": url, "qr": qr }));
                    json!({ "links": links.collect::<Vec<_>>() })
                });
                refusable(invite, 200)
            }
            ("DELETE", "invite") => {
                guests.close_invite();
                ok(&json!({}))
            }
            ("DELETE", id) if guests.remove(id) => ok(&json!({})),
            ("DELETE", _) => error(404, "not found"),
            _ => error(405, "method not allowed"),
        })
    }

    /// `/api/v1/lan/…` other than signing in: the code, the signed-in
    /// devices and the addresses' QR codes (this PC, and an admin on another
    /// device), signing out (another device). `None` for other paths.
    fn lan_answer(&self, method: &str, url: &str, asker: &Asker) -> Option<Answer> {
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let rest = path.strip_prefix("/api/v1/lan/")?;
        let now = Instant::now();
        let wall = SystemTime::now();
        // Checked before the body was read too (`screen_lan`, `screen`).
        let role = self.role(asker);
        let out = matches!(asker, Asker::Lan(_)) && rest == "sign-out";
        if role != lan::Role::Admin && !out {
            return Some(error(403, lan::role_refusal(role)));
        }
        Some(match (asker, method, rest) {
            (_, "POST", "code") => match self.lan.open_code(now) {
                Ok((code, expires_s)) => ok(&json!({ "code": code, "expires_s": expires_s })),
                Err(refused) => error(refused.status, &refused.text),
            },
            (_, "GET", "qr.svg") => {
                let svg = query_param(query, "u")
                    .and_then(percent_decode)
                    .and_then(|u| self.lan.qr_svg(&u));
                match svg {
                    Some(svg) => Answer {
                        status: 200,
                        content_type: Some("image/svg+xml"),
                        headers: Vec::new(),
                        body: svg.into_bytes(),
                    },
                    None => error(404, "not one of the addresses phones and tablets use"),
                }
            }
            (_, _, "qr.svg") => error(405, "method not allowed"),
            (_, "DELETE", "code") => {
                self.lan.cancel_code();
                ok(&json!({}))
            }
            (_, "DELETE", id) => match id.strip_prefix("sessions/") {
                Some(id) if self.lan.remove(id, now, wall) => ok(&json!({})),
                _ => error(404, "not found"),
            },
            (Asker::Lan(id), "POST", "sign-out") => {
                self.lan.remove(id, now, wall);
                let mut answer = ok(&json!({}));
                answer.headers.push(("Set-Cookie", lan::cleared_cookie()));
                answer
            }
            (_, _, "code") | (Asker::Lan(_), _, "sign-out") => error(405, "method not allowed"),
            _ => error(404, "not found"),
        })
    }

    /// `POST /api/v1/lan/sign-in` `{"code": "123456"}` from another device.
    fn sign_in(&self, request: &Incoming, peer: IpAddr) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SignIn {
            code: String,
        }
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        let Ok(body) = serde_json::from_slice::<SignIn>(&request.body) else {
            return error(400, "send {\"code\": \"123456\"}");
        };
        if body.code.len() > MAX_CODE {
            return error(400, "The code is 6 digits");
        }
        let agent = header(&request.headers, "User-Agent");
        let mut result =
            self.lan
                .sign_in(peer, &body.code, agent, Instant::now(), SystemTime::now());
        // Not this server's: maybe one another server of the cluster shows.
        // Counted here before asking, so the limits hold meanwhile.
        if let Err(SignInError::NoCode | SignInError::Wrong(_)) = result {
            match self.code_elsewhere(&body.code) {
                CodeCheck::Right => {
                    let (now, wall) = (Instant::now(), SystemTime::now());
                    result = self.lan.sign_in_with_anothers(peer, agent, now, wall);
                }
                CodeCheck::Wrong(left) if result == Err(SignInError::NoCode) => {
                    result = Err(SignInError::Wrong(left));
                }
                CodeCheck::Wrong(_) | CodeCheck::NoneOpen => {}
            }
        }
        match result {
            Ok(secret) => {
                let mut answer = ok(&json!({ "signed_in": true }));
                answer
                    .headers
                    .push(("Set-Cookie", lan::session_cookie(&secret)));
                answer
            }
            Err(SignInError::Throttled(seconds)) => {
                let minutes = seconds.div_ceil(60);
                let mut answer = error(
                    429,
                    &format!(
                        "Too many tries from this device. Try again in {minutes} minute{}.",
                        if minutes == 1 { "" } else { "s" }
                    ),
                );
                answer.headers.push(("Retry-After", seconds.to_string()));
                answer
            }
            Err(SignInError::Paused(seconds)) => {
                let minutes = seconds.div_ceil(60);
                let mut answer = error(
                    429,
                    &format!(
                        "Too many wrong codes were tried. Signing in is paused for {minutes} \
                         minute{}; then ask the PC for a new code.",
                        if minutes == 1 { "" } else { "s" }
                    ),
                );
                answer.headers.push(("Retry-After", seconds.to_string()));
                answer
            }
            Err(SignInError::NoCode) => error(
                403,
                "No code is open. On this PC or another server of its cluster, open Blueteeth, then Network \u{2192} \u{201c}Sign in another device\u{201d}.",
            ),
            Err(SignInError::Wrong(0)) => error(
                403,
                "That code isn't right, and it can't be used any more. Ask the PC for a new one.",
            ),
            Err(SignInError::Wrong(left)) => error(
                403,
                &format!(
                    "That code isn't right. {left} more tr{} with this code.",
                    if left == 1 { "y" } else { "ies" }
                ),
            ),
        }
    }

    /// `POST /api/v1/reopen`: `{"token"}` for this window's own page (its
    /// `Origin`, checked in [`Window::screen`], must be there).
    fn token_for_page(&self, request: &Incoming) -> Answer {
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        if header(&request.headers, "Origin").is_none() {
            return error(403, "not allowed from here");
        }
        ok(&json!({ "token": self.tokens.everyone }))
    }

    fn quick_edit(
        &self,
        body: &[u8],
        edit: impl FnOnce(&Shared, &Value) -> Result<Value, Refused>,
    ) -> Answer {
        match parse_body(body) {
            Ok(body) => refusable(edit(&self.shared, &body), 200),
            Err(answer) => answer,
        }
    }

    /// The programs with a window on the PC `id`, from its own service.
    fn list_programs(&self, id: &str, passed_on: bool) -> Answer {
        if passed_on || id == self.shared.computers().own_id() {
            return ok(&self.shared.list_programs());
        }
        let path = format!("/api/v1/programs/{id}");
        refusable(self.shared.ask_server(id, "POST", &path, &json!({})), 200)
    }

    /// Listens to a device on the computer it plays on ([`super::quick`]).
    fn device_buttons(&self, address: &str, body: &[u8], passed_on: bool) -> Answer {
        let request = match parse_body(body) {
            Ok(request) => request,
            Err(answer) => return answer,
        };
        // Asked five times a second while somebody listens: not built anew.
        let Some(at) = self.shared.device_read_lately_at(address) else {
            return error(404, "That device isn't connected now. Wake it first.");
        };
        if at == self.shared.computers().own_id() {
            return ok(&self.shared.quick_listen(address, request["start"] == true));
        }
        if passed_on {
            return error(409, "That device has just moved. Try again.");
        }
        let path = format!("/api/v1/devices/{address}/buttons");
        refusable(self.shared.ask_server(&at, "POST", &path, &request), 200)
    }

    /// A device's live facts: how it's connected from the server holding its
    /// node, and its controls from the computer it plays on, as only that one
    /// reads them. `controls_error` says why it couldn't be asked.
    fn diagnose_device(&self, address: &str, asker: &Asker) -> Answer {
        // What is typed on a keyboard is for an admin.
        let may_see = self.role(asker) == lan::Role::Admin;
        let own = self.shared.diagnose(address);
        // Read many times a second: the state others keep fresh will do.
        let own_id = self.shared.computers().own_id();
        let plays_at = self.shared.device_read_lately_at(address);
        let plays_at = plays_at.unwrap_or_else(|| own_id.clone());
        let holder = self.shared.device_elsewhere(address);
        let ask = |server: &str| self.ask_diagnose(server, address, may_see);
        let base = match &holder {
            Some(holder) => ask(holder).or_else(|why| own.clone().map_err(|_| why)),
            None => own.clone(),
        };
        let answer = if holder.as_ref().unwrap_or(&own_id) == &plays_at {
            base
        } else {
            let controls = if plays_at == own_id {
                own
            } else {
                ask(&plays_at)
            };
            match (base, controls) {
                (Ok(facts), Ok(controls)) => Ok(testing::with_controls(facts, &controls)),
                (Err(_), controls) => controls,
                (Ok(mut facts), Err(refused)) => {
                    facts["controls_error"] = json!(refused.text);
                    Ok(facts)
                }
            }
        };
        refusable(answer.map(|f| testing::shown(f, may_see)), 200)
    }

    /// A device's signal over the last ten minutes. The server holding its
    /// node hears it, so that one's readings are added to this one's.
    fn signal(&self, address: &str, passed_on: bool) -> Answer {
        let own = || {
            let model = self.shared.model();
            model
                .signal
                .json(address, Instant::now(), SystemTime::now())
        };
        let holder = if passed_on {
            None
        } else {
            self.shared.device_elsewhere(address)
        };
        let Some(holder) = holder else {
            return ok(&own());
        };
        let path = format!("/api/v1/signal?device={address}");
        let theirs = self.shared.ask_server(&holder, "GET", &path, &Value::Null);
        // Read after the wait, so both clocks are of the same moment.
        let mut all = own();
        // What came here with a device played over that server is the same
        // readings, under the server's id instead of the node's.
        if let Some(nodes) = all["nodes"].as_array_mut() {
            nodes.retain(|n| {
                !n["node"]
                    .as_str()
                    .is_some_and(crate::computers::is_computer_id)
            });
        }
        // One before 0.9.1 refuses: the window keeps what it sees live.
        if let Ok(theirs) = theirs {
            super::signal::add_others(&mut all, &theirs);
        }
        ok(&all)
    }

    fn radio(&self, serial: &str, after: u64) -> Answer {
        let now = Instant::now();
        let (answer, ask) = {
            let mut model = self.shared.model();
            let Some(node) = model.nodes.iter_mut().find(|n| n.serial == serial) else {
                return error(404, "there is no such node");
            };
            let knows = node.plugged_in
                && node
                    .firmware
                    .is_some_and(|f| f >= super::radio::RADIO_FIRMWARE);
            (
                ok(&node.radio.json(after, now)),
                knows && node.radio.looked_at(now),
            )
        };
        if ask {
            let seconds = super::radio::WATCH_SECONDS;
            self.shared
                .send_to_node(serial, Message::RadioWatch { seconds });
        }
        answer
    }

    /// The facts another server has of a device; with the keys held if the
    /// asker may see them and that server reads them (since 0.9.0).
    fn ask_diagnose(&self, server: &str, address: &str, keys: bool) -> Result<Value, Refused> {
        let keys = keys && !crate::role::is_client() && self.shared.knows_wishes(server);
        let path = format!(
            "/api/v1/devices/{address}/diagnose{}",
            if keys { "/keys" } else { "" }
        );
        self.shared.ask_server(server, "GET", &path, &Value::Null)
    }

    fn patch_device(&self, address: &str, body: &[u8]) -> Answer {
        let patch = match parse_body(body) {
            Ok(patch) => patch,
            Err(answer) => return answer,
        };

        refusable(self.shared.patch_device(address, &patch, "window"), 200)
    }

    fn patch_settings(&self, body: &[u8], asker: &Asker) -> Answer {
        let patch = match parse_body(body) {
            Ok(patch) => patch,
            Err(answer) => return answer,
        };
        if *asker != Asker::Pc && lan::local_settings(&patch) {
            return error(403, lan::ONLY_HERE);
        }
        if let Some(computer) = patch["computers"]["default"].as_str() {
            if let Err(refused) = self.shared.check_plays(computer) {
                return refusable(Err(refused), 200);
            }
        }
        if let Some(folder) = patch["advanced"]["window_files"].as_str() {
            if !folder.is_empty() {
                if let Err(why) = self.shared.check_window_files(folder) {
                    return error(400, &format!("Not used: {why}"));
                }
            }
        }
        let edited = match self.shared.edit_settings(|c| c.patch_settings(&patch)) {
            Ok(edited) => edited,
            Err(e) => return refusable(Err(e.into()), 200),
        };
        info!("window: settings changed ({})", keys(&patch));
        self.shared.presentation_changed();
        let before = &edited.before.settings.roaming;
        if *before != edited.after.settings.roaming {
            self.shared.roaming_changed(before);
        }
        ok(&json!({ "settings": edited.after.settings, "applies": edited.value }))
    }

    /// Checks the network and password, and sends them to the node. The
    /// password is never logged or kept: it goes into the message, which is
    /// zeroed once sent.
    fn set_node_wifi(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        struct Join {
            ssid: String,
            password: String,
        }
        let join: Join = match serde_json::from_slice(body) {
            Ok(join) => join,
            Err(_) => return error(400, "send {\"ssid\": \"…\", \"password\": \"…\"}"),
        };
        match super::node_wifi::Network::new(join.ssid, join.password) {
            Ok(network) => self.send_wifi(serial, network.setup(), "join a Wi-Fi network"),
            Err(e) => error(e.status, &e.text),
        }
    }

    fn node_setup_network(&self, serial: &str) -> Answer {
        let keys = self.shared.computers().key_store();
        match keys.and_then(|keys| keys.setup_network(serial)) {
            Some((ssid, password)) => {
                info!("window: showed the phone set-up password of node {serial}");
                ok(&json!({ "ssid": ssid, "password": *password }))
            }
            None => error(
                409,
                "This server doesn't know it yet: a node with firmware newer than 0.15.0 tells it when it connects. Older firmware opens the network without a password",
            ),
        }
    }

    /// Keeps the owner's wish for a node's Bluetooth, and sends it at once
    /// if the node is connected; otherwise it's applied when it connects.
    /// Starts a node's firmware update. The body may be empty, or
    /// `{"older": true}` once the owner confirmed going back to an older
    /// version (the window asks first).
    fn update_node(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize, Default)]
        struct Ask {
            #[serde(default)]
            older: bool,
        }
        let ask = if body.iter().all(u8::is_ascii_whitespace) {
            Ask::default()
        } else {
            let Ok(ask) = serde_json::from_slice::<Ask>(body) else {
                return error(
                    400,
                    "send nothing, or {\"older\": true} to go back to an older version",
                );
            };
            ask
        };
        match self.shared.start_update(serial, ask.older) {
            Ok(version) => {
                let version = version_text(version);
                if ask.older {
                    info!(
                        "window: updating node {serial} to firmware {version} (going back allowed)"
                    );
                } else {
                    info!("window: updating node {serial} to firmware {version}");
                }
                json_answer(202, &json!({ "updating": true, "version": version }))
            }
            Err(e) => error(409, &e.to_string()),
        }
    }

    fn set_node_bluetooth(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        struct Switch {
            enabled: bool,
        }
        let Ok(switch) = serde_json::from_slice::<Switch>(body) else {
            return error(400, "send {\"enabled\": true} or {\"enabled\": false}");
        };
        let sent = match self.shared.set_node_bluetooth(serial, switch.enabled) {
            Ok(sent) => sent,
            Err(refused) => return refusable(Err(refused), 200),
        };
        info!(
            "window: node {serial}: Bluetooth {}{}",
            if switch.enabled { "on" } else { "off" },
            if sent { "" } else { " when it connects" }
        );
        let config = self.shared.config();
        let bluetooth = self.shared.model().node_bluetooth_json(serial, &config);
        ok(&json!({
            "bluetooth": bluetooth,
            "applies": if sent { "now" } else { "conn" },
        }))
    }

    /// `POST /api/v1/scan`: on every node of the cluster, or the ones asked
    /// for ([`Shared::scan_everywhere`]).
    fn start_scan(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        struct Scan {
            nodes: Option<Vec<String>>,
            seconds: Option<u8>,
        }
        let Ok(scan) = optional_body::<Scan>(body) else {
            return error(
                400,
                "send {\"nodes\": [serials] or null, \"seconds\": 1 to 60}",
            );
        };
        if let Some(nodes) = &scan.nodes {
            if nodes.is_empty() || nodes.len() > 16 || !nodes.iter().all(|n| valid_serial(n)) {
                return error(400, "nodes: 1 to 16 node serials, or null for all");
            }
        }
        refusable(
            if passed_on {
                self.shared.start_scan(scan.nodes, scan.seconds)
            } else {
                self.shared.scan_everywhere(scan.nodes, scan.seconds)
            },
            202,
        )
    }

    fn stop_scan(&self, passed_on: bool) -> Answer {
        ok(&if passed_on {
            self.shared.stop_scan()
        } else {
            self.shared.stop_scan_everywhere()
        })
    }

    fn clear_scan(&self, passed_on: bool) -> Answer {
        ok(&if passed_on {
            self.shared.clear_scan()
        } else {
            self.shared.clear_scan_everywhere()
        })
    }

    fn pair(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Pair {
            address: String,
            node: Option<String>,
            /// From MQTT on another server: as a controller only.
            #[serde(default)]
            controller: bool,
        }
        let Ok(pair) = serde_json::from_slice::<Pair>(body) else {
            return error(
                400,
                "send {\"address\": \"AA:BB:CC:DD:EE:FF\", \"node\": serial or null}",
            );
        };
        let Some(address) = crate::hex::address(&pair.address) else {
            return error(400, "address: AA:BB:CC:DD:EE:FF");
        };
        let node = pair.node.as_deref();
        if node.is_some_and(|n| !valid_serial(n)) {
            return error(
                400,
                "node: a node serial, or null for the one that hears it best",
            );
        }
        refusable(
            if pair.controller {
                self.shared.start_pair_controller(address, node)
            } else if passed_on {
                self.shared.start_pair(address, node)
            } else {
                self.shared.pair_everywhere(address, node)
            },
            202,
        )
    }

    /// `DELETE /api/v1/pair`: on every server, unless another passed it on.
    fn dismiss_pair(&self, passed_on: bool) -> Answer {
        let answer = if passed_on {
            self.shared.dismiss_pair()
        } else {
            self.shared.dismiss_pair_everywhere()
        };
        refusable(answer, 200)
    }

    fn pair_input(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            answer: String,
            passkey: Option<u32>,
        }
        let Ok(input) = serde_json::from_slice::<Input>(body) else {
            return error(
                400,
                "send {\"answer\": \"accept\" | \"reject\" | \"passkey\", \"passkey\": 123456}",
            );
        };
        if !passed_on {
            let elsewhere = if input.answer == "refuse" {
                let here = self.shared.radio().has_ask(input.passkey, None);
                (!here)
                    .then(|| {
                        self.shared
                            .remote_pairing()
                            .into_iter()
                            .find_map(|(id, _, p)| {
                                p["asks"]
                                    .as_array()?
                                    .iter()
                                    .any(|a| a["id"].as_u64() == input.passkey.map(u64::from))
                                    .then_some(id)
                            })
                    })
                    .flatten()
            } else {
                self.shared.pairing_elsewhere()
            };
            if let Some(id) = elsewhere {
                let body = json!({ "answer": input.answer, "passkey": input.passkey });
                let answer = self
                    .shared
                    .ask_server(&id, "POST", "/api/v1/pair/input", &body);
                return refusable(answer, 202);
            }
        }
        refusable(self.shared.pair_input(&input.answer, input.passkey), 202)
    }

    fn node_settings(&self, serial: &str, body: &[u8]) -> Answer {
        let change: NodeChange = match serde_json::from_slice(body) {
            Ok(change) => change,
            Err(e) => return error(400, &format!("not a valid change: {e}")),
        };
        if change == NodeChange::default() {
            return error(400, "nothing to change");
        }
        refusable(self.shared.change_node(serial, &change), 200)
    }

    fn send_wifi(&self, serial: &str, message: Message, what: &str) -> Answer {
        match self.shared.send_wifi_setup(serial, message) {
            Ok(()) => {
                info!("window: asked node {serial} to {what}");
                json_answer(202, &json!({ "sent": true }))
            }
            Err(e) => error(409, &e.to_string()),
        }
    }
}

/// Where `method` and `url` go.
#[must_use]
pub fn route(method: &str, url: &str) -> Route {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let only = |wanted: &str, route: Route| {
        if method == wanted {
            route
        } else {
            Route::WrongMethod
        }
    };
    if let Some(api) = path.strip_prefix("/api/v1/") {
        let parts: Vec<&str> = api.split('/').collect();
        return match parts.as_slice() {
            ["status"] => only("GET", Route::Status),
            ["state"] => only("GET", Route::State),
            ["events"] => only("GET", Route::Events),
            ["radio"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                match query_param(query, "node").filter(|s| valid_serial(s)) {
                    Some(node) => only("GET", Route::Radio(node.to_owned(), after.unwrap_or(0))),
                    None => Route::NotFound,
                }
            }
            ["signal"] => {
                let device = query_param(query, "device")
                    .map(|d| d.replace("%3A", ":").replace("%3a", ":"))
                    .and_then(|d| parse_address(&d));
                only("GET", Route::Signal(device))
            }
            ["log"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                only("GET", Route::Log(after.unwrap_or(0)))
            }
            ["switch2-wake"] => only("POST", Route::WakeSwitch2),
            ["capture"] => {
                let number = |name| query_param(query, name).and_then(|a| a.parse().ok());
                match method {
                    "GET" => {
                        Route::Capture(number("after").unwrap_or(0), number("log").unwrap_or(0))
                    }
                    "POST" => Route::StartCapture,
                    _ => Route::WrongMethod,
                }
            }
            ["logs"] => only("GET", Route::LogDays),
            ["logs", date] if super::logs::valid_date(date) => {
                let from = query_param(query, "from").and_then(|a| a.parse().ok());
                only("GET", Route::LogDay((*date).to_owned(), from.unwrap_or(0)))
            }
            ["settings"] => match method {
                "GET" => Route::GetSettings,
                "PATCH" => Route::PatchSettings,
                _ => Route::WrongMethod,
            },
            ["devices", address] => match parse_address(address) {
                Some(address) => only("PATCH", Route::PatchDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "forget"] => match parse_address(address) {
                Some(address) => only("POST", Route::ForgetDevice(address)),
                None => Route::NotFound,
            },
            ["forgotten", address] => match parse_address(address) {
                Some(address) => only("DELETE", Route::DropForgotten(address)),
                None => Route::NotFound,
            },
            ["devices", address, "reconnect"] => match parse_address(address) {
                Some(address) => only("POST", Route::ReconnectDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "buttons"] => match parse_address(address) {
                Some(address) => only("POST", Route::DeviceButtons(address)),
                None => Route::NotFound,
            },
            ["automations"] => only("POST", Route::AddAutomation),
            ["automations", "try"] => only("POST", Route::TryAutomation),
            ["automations", "asks", id] if quick::valid_id(id) => {
                only("POST", Route::AnswerAutomation((*id).to_owned()))
            }
            ["automations", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchAutomation((*id).to_owned()),
                "DELETE" => Route::RemoveAutomation((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["programs"] => only("POST", Route::ReportPrograms),
            ["popup"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                only("GET", Route::Popup(after))
            }
            ["programs", id] if crate::computers::is_computer_id(id) => {
                only("POST", Route::ListPrograms((*id).to_owned()))
            }
            ["coverage"] => match method {
                "POST" => Route::AddSpot,
                "DELETE" => Route::RemoveSpot(None),
                _ => Route::WrongMethod,
            },
            ["coverage", id] => only("DELETE", Route::RemoveSpot(Some((*id).to_owned()))),
            ["button-profiles"] => only("POST", Route::AddButtons),
            ["button-profiles", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchButtons((*id).to_owned()),
                "DELETE" => Route::RemoveButtons((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["console-presets"] => only("POST", Route::AddConsolePreset),
            ["console-presets", id, "reset"] if preset_id(id) => {
                only("POST", Route::ResetConsolePreset((*id).to_owned()))
            }
            ["console-presets", id] if preset_id(id) => match method {
                "PATCH" => Route::PatchConsolePreset((*id).to_owned()),
                "DELETE" => Route::RemoveConsolePreset((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["rooms"] => only("POST", Route::AddRoom),
            ["rooms", "order"] => only("POST", Route::OrderRooms),
            ["rooms", "place"] => only("POST", Route::PlaceInRoom),
            ["rooms", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchRoom((*id).to_owned()),
                "DELETE" => Route::RemoveRoom((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["quick-switches"] => only("POST", Route::AddQuickSwitch),
            ["quick-switches", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchQuickSwitch((*id).to_owned()),
                "DELETE" => Route::RemoveQuickSwitch((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["quick-switches", id, "run"] if quick::valid_id(id) => {
                only("POST", Route::RunQuickSwitch((*id).to_owned()))
            }
            ["devices", address, "play-here"] => match parse_address(address) {
                Some(address) => only("POST", Route::PlayHere(address)),
                None => Route::NotFound,
            },
            ["devices", address, "borrow"] => match parse_address(address) {
                Some(address) => only("POST", Route::Borrow(address)),
                None => Route::NotFound,
            },
            ["devices", address, "borrow", "keep"] => match parse_address(address) {
                Some(address) => only("POST", Route::KeepLoan(address)),
                None => Route::NotFound,
            },
            ["devices", address, "give-back"] => match parse_address(address) {
                Some(address) => only("POST", Route::GiveBack(address)),
                None => Route::NotFound,
            },
            ["devices", address, "node"] => match parse_address(address) {
                Some(address) => only("POST", Route::ConnectThrough(address)),
                None => Route::NotFound,
            },
            ["devices", address, "reconnect-bluetooth"] => match parse_address(address) {
                Some(address) => only("POST", Route::ReconnectBluetooth(address)),
                None => Route::NotFound,
            },
            ["devices", address, "disconnect-bluetooth"] => match parse_address(address) {
                Some(address) => only("POST", Route::DisconnectBluetooth(address)),
                None => Route::NotFound,
            },
            ["devices", address, "identify"] => match parse_address(address) {
                Some(address) => only("POST", Route::IdentifyDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "diagnose", "keys"] => match parse_address(address) {
                Some(address) => only("GET", Route::DiagnoseKeys(address)),
                None => Route::NotFound,
            },
            ["devices", address, "diagnose"] => match parse_address(address) {
                Some(address) => only("GET", Route::DiagnoseDevice(address)),
                None => Route::NotFound,
            },
            ["scan"] => match method {
                "POST" => Route::StartScan,
                "DELETE" => Route::StopScan,
                _ => Route::WrongMethod,
            },
            ["scan", "results"] => only("DELETE", Route::ClearScan),
            ["pair"] => match method {
                "POST" => Route::Pair,
                "DELETE" => Route::DismissPair,
                _ => Route::WrongMethod,
            },
            ["pair", "input"] => only("POST", Route::PairInput),
            ["nodes", serial, "settings"] if valid_serial(serial) => {
                only("POST", Route::NodeSettings((*serial).to_owned()))
            }
            ["nodes", serial, "identify"] if valid_serial(serial) => {
                only("POST", Route::IdentifyNode((*serial).to_owned()))
            }
            ["nodes", serial, "restart"] if valid_serial(serial) => {
                only("POST", Route::RestartNode((*serial).to_owned()))
            }
            ["nodes", serial, "identity"] if valid_serial(serial) => {
                only("POST", Route::NodeIdentity((*serial).to_owned()))
            }
            ["nodes", serial, "forget"] if valid_serial(serial) => {
                only("POST", Route::ForgetNode((*serial).to_owned()))
            }
            ["serial", "flash"] => only("POST", Route::FlashSerial),
            ["upgrade"] => only("POST", Route::Upgrade),
            ["upgrade", "all"] => only("POST", Route::UpgradeAll),
            ["adapters"] => only("GET", Route::Adapters),
            ["adapters", key, "use"] if valid_adapter_key(key) => {
                only("POST", Route::UseAdapter((*key).to_owned()))
            }
            ["adapters", key, "remove"] if valid_adapter_key(key) => {
                only("POST", Route::RemoveAdapter((*key).to_owned()))
            }
            ["adapters", key, action @ ("start" | "stop" | "restart")]
                if valid_adapter_key(key) =>
            {
                let action = match *action {
                    "start" => "start",
                    "stop" => "stop",
                    _ => "restart",
                };
                only("POST", Route::AdapterAction((*key).to_owned(), action))
            }
            ["boards", drive, "flash"] if boards::valid_drive(drive) => {
                only("POST", Route::FlashBoard(drive.to_ascii_uppercase()))
            }
            ["nodes", serial, "update"] if valid_serial(serial) => {
                only("POST", Route::UpdateNode((*serial).to_owned()))
            }
            ["nodes", serial, "borrow"] if valid_serial(serial) => {
                only("POST", Route::BorrowNode((*serial).to_owned()))
            }
            ["nodes", serial, "solo"] if valid_serial(serial) => {
                only("POST", Route::SoloNode((*serial).to_owned()))
            }
            ["nodes", serial, "bluetooth"] if valid_serial(serial) => {
                only("POST", Route::SetNodeBluetooth((*serial).to_owned()))
            }
            ["nodes", serial, "wifi"] if valid_serial(serial) => match method {
                "POST" => Route::SetNodeWifi((*serial).to_owned()),
                "DELETE" => Route::ForgetNodeWifi((*serial).to_owned()),
                _ => Route::WrongMethod,
            },
            ["wifi", "change"] => only("POST", Route::ChangeWifi),
            ["rebalance"] => only("POST", Route::Rebalance),
            ["wifi", "saved"] => match method {
                "POST" => Route::SaveWifi,
                "DELETE" => Route::ForgetSavedWifi,
                _ => Route::WrongMethod,
            },
            ["nodes", serial, "look"] if valid_serial(serial) => {
                only("PATCH", Route::NodeLook((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "change"] if valid_serial(serial) => {
                only("POST", Route::ChangeNodeWifi((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "scan"] if valid_serial(serial) => {
                only("POST", Route::ScanNodeWifi((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "phone"] if valid_serial(serial) => {
                only("POST", Route::NodeSetupNetwork((*serial).to_owned()))
            }
            _ => Route::NotFound,
        };
    }
    match assets::find(path) {
        Some(asset) => only("GET", Route::Asset(asset)),
        None => Route::NotFound,
    }
}

/// Whether a `Host` header names this server.
#[must_use]
pub fn host_ok(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|host| {
        let host = host.trim();
        host == format!("127.0.0.1:{port}")
            || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
    })
}

/// Whether an `Origin` header, if any, is this server.
#[must_use]
pub fn origin_ok(origin: Option<&str>, port: u16) -> bool {
    origin.is_none_or(|origin| {
        let origin = origin.trim();
        origin == format!("http://127.0.0.1:{port}")
            || origin.eq_ignore_ascii_case(&format!("http://localhost:{port}"))
    })
}

/// `Sec-Fetch-Site`, which browsers put on every request: only this
/// window's own pages (`same-origin`) and what the person typed or opened
/// (`none`). Another site's request, even one it can't read the answer of
/// (an image, a link), is refused. Programs that aren't browsers don't send
/// it.
#[must_use]
pub fn fetch_site_ok(site: Option<&str>) -> bool {
    site.is_none_or(|s| matches!(s.trim(), "same-origin" | "none"))
}

/// One server-sent event. Each line of `data` gets its own `data:` field.
#[must_use]
pub fn sse_frame(event: &str, data: &str) -> String {
    let mut frame = format!("event: {event}\n");
    for line in data.split('\n') {
        frame.push_str("data: ");
        frame.push_str(line.trim_end_matches('\r'));
        frame.push('\n');
    }
    frame.push('\n');
    frame
}

/// One of the page's files, or "you have it" (304) to a browser that holds
/// this build's. `no-cache`: kept, but asked about each time, so a new
/// version of the service is never shown with an old page. They hold no
/// data, so keeping them tells nobody anything.
fn asset_answer(asset: &assets::Asset, headers: &[(String, String)]) -> Answer {
    let tag = assets::tag();
    let has = header(headers, "If-None-Match")
        .is_some_and(|held| held.split(',').any(|one| one.trim() == tag));
    Answer {
        status: if has { 304 } else { 200 },
        content_type: Some(asset.content_type),
        headers: vec![
            ("ETag", tag.to_owned()),
            ("Cache-Control", "no-cache".into()),
        ],
        body: if has {
            Vec::new()
        } else {
            asset.body.as_bytes().to_vec()
        },
    }
}

/// The HTTP head that starts an event stream.
#[must_use]
pub fn sse_head() -> String {
    let mut head = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n");
    for (name, value) in SECURITY_HEADERS {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head
}

// =============================================================================
// Helpers
// =============================================================================

/// The HTTPS port for other devices: the window's port + 1 (47801).
#[must_use]
pub fn lan_port(port: u16) -> u16 {
    port.checked_add(1).unwrap_or(port - 1)
}

/// The sign-in path, only over the network.
const SIGN_IN: &str = "/api/v1/lan/sign-in";

/// `url` without its query.
fn path_of(url: &str) -> &str {
    url.split_once('?').map_or(url, |(p, _)| p)
}

impl Reply {
    /// This reply if it is one of the page's files or a refusal; else 401
    /// (for a request from another device without a session).
    fn only_files(self) -> Self {
        match self {
            Self::Answer(answer) if answer.status != 200 || answer.content_type != Some(JSON) => {
                Self::Answer(answer)
            }
            _ => Self::Answer(error(401, "Sign in with the code shown on the PC")),
        }
    }
}

/// The window token a request has.
fn page_token(headers: &[(String, String)]) -> Option<&str> {
    header(headers, TOKEN_HEADER)
        .or_else(|| OLD_TOKEN_HEADERS.iter().find_map(|h| header(headers, h)))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Whether `id` can be a console preset's: a built-in one's, or an added
/// one's.
fn preset_id(id: &str) -> bool {
    crate::console::presets::find(id).is_some() || quick::valid_id(id)
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// `%XX`-decoded `text` (as `encodeURIComponent` makes it), if it is
/// valid UTF-8 with valid escapes.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A node serial as the URL gives it: 1 to 32 ASCII letters and digits.
/// Whether a request reads a server's log, log files or diagnostics, or is
/// about its capture, which has log lines too.
fn about_logs(method: &str, url: &str) -> bool {
    (method, path_of(url)) == ("POST", "/api/v1/diagnostics")
        || matches!(
            route(method, url),
            Route::Log(_)
                | Route::LogDays
                | Route::LogDay(..)
                | Route::Capture(..)
                | Route::StartCapture
        )
}

/// An adapter's key on the adapters page (adapters::key): 12 hex digits.
fn valid_adapter_key(text: &str) -> bool {
    text.len() == 12
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn valid_serial(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 200 with `value`.
pub(crate) fn ok(value: &Value) -> Answer {
    json_answer(200, value)
}

/// A refusal: `{"error": text}`.
pub(crate) fn error(status: u16, text: &str) -> Answer {
    json_answer(status, &json!({ "error": text }))
}

/// `status` with `value`.
pub(crate) fn json_answer(status: u16, value: &Value) -> Answer {
    Answer {
        status,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: value.to_string().into_bytes(),
    }
}

/// A JSON body that may be left out (empty means the defaults).
fn optional_body<T: serde::de::DeserializeOwned + Default>(body: &[u8]) -> Result<T, ()> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|_| ())
}

/// A pairing or node answer: `status` with the value, or the refusal.
pub(crate) fn refusable(result: Result<Value, Refused>, status: u16) -> Answer {
    match result {
        Ok(value) => json_answer(status, &value),
        Err(refused) => error(refused.status, &refused.text),
    }
}

fn parse_body(body: &[u8]) -> Result<Value, Answer> {
    serde_json::from_slice(body).map_err(|e| error(400, &format!("not valid JSON: {e}")))
}

/// The fields a patch names, for the log, such as `general.theme`.
fn keys(patch: &Value) -> String {
    let mut names = Vec::new();
    if let Some(fields) = patch.as_object() {
        for (key, value) in fields {
            match value.as_object() {
                Some(inner) => names.extend(inner.keys().map(|k| format!("{key}.{k}"))),
                None => names.push(key.clone()),
            }
        }
    }
    names.join(", ")
}

/// Answers a connection over the cap 503 and closes it.
fn busy(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    // Take what's there of the request, so closing doesn't reset the answer.
    let _ = stream.read(&mut [0u8; 4096]);
    let busy = error(503, "the Blueteeth window is busy; try again");
    let _ = front::write_answer(&mut stream, busy, false);
    let _ = stream.shutdown(Shutdown::Write);
}

/// Answers the requests on one local connection, and runs the event
/// stream if the last asked for it.
fn local_connection(window: &Window, stream: TcpStream, limits: Limits) -> io::Result<()> {
    static NEVER: AtomicBool = AtomicBool::new(false);
    stream.set_read_timeout(Some(front::TICK.min(limits.head)))?;
    stream.set_write_timeout(Some(limits.body))?;
    stream.set_nodelay(true)?;
    let caller = Caller::of(&stream);
    let mut conn = Conn::new(stream);
    let Some(asker) = front::requests(window, &mut conn, Side::Pc(&caller), &NEVER, limits)? else {
        return Ok(());
    };
    // One who is no longer an administrator: the stream ends, and the page
    // asks for the next as who it is now.
    let was = asker == Asker::Pc && caller.administrator();
    let still = || !was || caller.administrator();
    let Some(slot) = window.stream_slot() else {
        let full = error(503, "too many Blueteeth windows are open");
        return front::write_answer(&mut conn.stream, full, false);
    };
    conn.stream.set_read_timeout(None)?;
    stream_events(window, Box::new(conn.stream), &asker, &still);
    drop(slot);
    Ok(())
}

/// Sent on the event stream in place of a state that is as the last one was.
const SAME_STATE: &str = ":same\n\n";

/// Sends the state about once a second and, to an admin, each new log line,
/// until the client goes away, `still` says no or, for another device, its
/// session ends or the window is closed to the network.
pub(super) fn stream_events(
    window: &Window,
    mut out: Box<dyn Write + Send>,
    asker: &Asker,
    still: &dyn Fn() -> bool,
) {
    let send = |out: &mut Box<dyn Write + Send>, text: &str| {
        out.write_all(text.as_bytes()).and_then(|()| out.flush())
    };
    if send(&mut out, &sse_head()).is_err() || send(&mut out, "retry: 2000\n\n").is_err() {
        return;
    }
    let logs = window.shared.logs.clone();
    let mut seq = logs.last_seq();
    let mut next_state = Instant::now();
    // The state as last sent: an unchanged one goes as a short comment (the
    // page then knows it's as it was, and that the stream is alive).
    let mut sent = String::new();
    loop {
        if let Asker::Lan(id) = asker {
            window.review_sessions();
            if !window.lan.alive(id, SystemTime::now()) || !window.lan.status().running {
                return;
            }
        }
        if !still() {
            return;
        }
        if Instant::now() >= next_state {
            let state = window.recent_state_for(asker).to_string();
            let frame = if state == sent {
                SAME_STATE.to_owned()
            } else {
                sse_frame("state", &state)
            };
            if send(&mut out, &frame).is_err() {
                return;
            }
            sent = state;
            next_state = Instant::now() + STATE_INTERVAL;
        }
        let lines = logs.wait_after(seq, next_state.saturating_duration_since(Instant::now()));
        if lines.is_empty() {
            continue;
        }
        if let Some(last) = lines.last() {
            seq = last.seq;
        }
        if window.role(asker) != lan::Role::Admin {
            continue;
        }
        let frames: String = {
            let config = window.shared.config();
            lines
                .iter()
                .map(|l| sse_frame("log", &line_json(l, &config).to_string()))
                .collect()
        };
        if send(&mut out, &frames).is_err() {
            return;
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

    #[test]
    fn a_browser_that_holds_the_pages_files_isnt_sent_them_again() {
        let asset = assets::find("/app.js").unwrap();
        let first = asset_answer(asset, &[]);
        assert_eq!(first.status, 200);
        assert!(!first.body.is_empty());
        assert!(first
            .headers
            .contains(&("Cache-Control", "no-cache".into())));
        let held = vec![("if-none-match".to_owned(), assets::tag().to_owned())];
        let again = asset_answer(asset, &held);
        assert_eq!((again.status, again.body.len()), (304, 0));
        let other = vec![("If-None-Match".to_owned(), "\"0000\"".to_owned())];
        assert_eq!(asset_answer(asset, &other).status, 200);
    }

    #[test]
    fn only_what_may_change_the_state_has_it_built_again() {
        let fine = Reply::Answer(ok(&json!({})));
        let refused = Reply::Answer(error(409, "no"));
        assert!(changes_state("PATCH", "/api/v1/settings", &fine));
        assert!(changes_state("POST", "/api/v1/rooms", &fine));
        assert!(!changes_state("GET", "/api/v1/state", &fine));
        assert!(!changes_state("PATCH", "/api/v1/settings", &refused));
        assert!(!changes_state("POST", "/api/v1/programs", &fine));
        assert!(!changes_state(
            "POST",
            "/api/v1/devices/AA:BB:CC:DD:EE:FF/buttons",
            &fine
        ));
    }

    #[test]
    fn a_clients_window_only_looks_joins_and_leaves() {
        for (method, path) in [
            ("GET", "/api/v1/state"),
            ("GET", "/api/v1/events"),
            ("GET", "/app.js"),
            ("POST", "/api/v1/computers"),
            ("POST", "/api/v1/computers/leave"),
            ("POST", "/api/v1/lan/sign-out"),
            ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/identify"),
            ("POST", "/api/v1/programs"),
            ("POST", "/api/v1/automations/asks/0000000a"),
        ] {
            assert!(client_may_ask(method, path), "{method} {path}");
        }
        for (method, path) in [
            ("PATCH", "/api/v1/settings"),
            ("PATCH", "/api/v1/devices/AA:BB:CC:DD:EE:FF"),
            ("POST", "/api/v1/pair/start"),
            ("DELETE", "/api/v1/computers/RC0000000000000B"),
            ("POST", "/api/v1/computers/RC0000000000000B/lost"),
            ("POST", "/api/v1/computers/RC0000000000000B/name"),
            ("POST", "/api/v1/nodes/2307530000006681/forget"),
            ("POST", "/api/v1/lan/code"),
            ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/forget"),
            ("POST", "/api/v1/devices/nope/identify"),
            ("POST", "/api/v1/automations"),
            ("PATCH", "/api/v1/automations/0000000a"),
        ] {
            assert!(!client_may_ask(method, path), "{method} {path}");
        }
    }
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;
    use std::io::BufRead;
    use std::net::TcpStream;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    const PORT: u16 = 47_800;

    fn window() -> Window {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        Window::new(Arc::new(shared), TOKEN.into(), PORT)
    }

    fn request(method: &str, url: &str, headers: &[(&str, &str)], body: &str) -> Incoming {
        let mut all = vec![("Host".to_owned(), format!("127.0.0.1:{PORT}"))];
        all.extend(
            headers
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned())),
        );
        Incoming {
            method: method.into(),
            url: url.into(),
            headers: all,
            body: body.as_bytes().to_vec(),
            body_too_large: false,
            passed_on: false,
        }
    }

    fn answer(reply: Reply) -> Answer {
        match reply {
            Reply::Answer(answer) => answer,
            Reply::Events => panic!("expected an answer"),
        }
    }

    fn body(answer: &Answer) -> Value {
        serde_json::from_slice(&answer.body).unwrap()
    }

    const AUTH: (&str, &str) = (TOKEN_HEADER, TOKEN);

    #[test]
    fn hosts_and_origins_are_checked() {
        assert!(host_ok(Some("127.0.0.1:47800"), PORT));
        assert!(host_ok(Some("localhost:47800"), PORT));
        assert!(!host_ok(Some("evil.example:47800"), PORT));
        assert!(!host_ok(Some("127.0.0.1"), PORT));
        assert!(!host_ok(None, PORT));
        assert!(origin_ok(None, PORT));
        assert!(origin_ok(Some("http://localhost:47800"), PORT));
        assert!(!origin_ok(Some("http://evil.example"), PORT));
        assert!(!origin_ok(Some("null"), PORT));

        let w = window();
        let mut bad = request("GET", "/", &[], "");
        bad.headers[0].1 = "rebound.example:47800".into();
        assert_eq!(answer(w.handle(&bad)).status, 403);
        let cross = request(
            "GET",
            "/api/v1/state",
            &[AUTH, ("Origin", "http://x.example")],
            "",
        );
        assert_eq!(answer(w.handle(&cross)).status, 403);
    }

    #[test]
    fn the_token_can_be_turned_off_and_other_sites_stay_out() {
        let w = window();
        let state = || request("GET", "/api/v1/state", &[], "");
        assert_eq!(answer(w.handle(&state())).status, 401, "on by default");
        let off = request(
            "PATCH",
            "/api/v1/settings",
            &[AUTH],
            r#"{"advanced":{"tray_only":false}}"#,
        );
        assert_eq!(answer(w.handle(&off)).status, 200);
        assert_eq!(answer(w.handle(&state())).status, 200, "no token needed");
        // A browser says where a request comes from: another site is refused
        // even for a request it couldn't read the answer of.
        for site in ["cross-site", "same-site"] {
            let blind = request("GET", "/api/v1/state", &[("Sec-Fetch-Site", site)], "");
            assert_eq!(answer(w.handle(&blind)).status, 403, "{site}");
            let with_token = request(
                "GET",
                "/api/v1/state",
                &[AUTH, ("Sec-Fetch-Site", site)],
                "",
            );
            assert_eq!(
                answer(w.handle(&with_token)).status,
                403,
                "{site}, token or not"
            );
        }
        for site in ["same-origin", "none"] {
            let own = request("GET", "/api/v1/state", &[("Sec-Fetch-Site", site)], "");
            assert_eq!(answer(w.handle(&own)).status, 200, "{site}");
        }
    }

    #[test]
    fn the_windows_own_page_is_given_the_token_on_refresh() {
        let w = window();
        let origin = format!("http://127.0.0.1:{PORT}");
        let own = [("Origin", origin.as_str())];
        let ask = answer(w.handle(&request("POST", "/api/v1/reopen", &own, "")));
        let given = body(&ask)["token"].as_str().unwrap().to_owned();
        assert_eq!(given, w.tokens.everyone, "never the administrators'");
        let page = [(TOKEN_HEADER, given.as_str())];
        assert_eq!(
            answer(w.handle(&request("GET", "/api/v1/state", &page, ""))).status,
            200
        );
        // Not without an Origin, not from elsewhere, not by GET.
        assert_eq!(
            answer(w.handle(&request("POST", "/api/v1/reopen", &[], ""))).status,
            403
        );
        let cross = [("Origin", "https://evil.example")];
        assert_eq!(
            answer(w.handle(&request("POST", "/api/v1/reopen", &cross, ""))).status,
            403
        );
        assert_eq!(
            answer(w.handle(&request("GET", "/api/v1/reopen", &own, ""))).status,
            405
        );
        let status = answer(w.handle(&request("GET", "/api/v1/status", &[AUTH], "")));
        assert_eq!(body(&status)["devices"], json!([]));
    }

    #[test]
    fn only_an_administrators_programs_have_full_control() {
        let w = window();
        let everyone = w.tokens.everyone.clone();
        let page = [(TOKEN_HEADER, everyone.as_str())];
        let ask = |method: &str, path: &str, text: &str, administrator: bool| match w
            .handle_from(&request(method, path, &page, text), &|| administrator)
        {
            Reply::Answer(answer) => answer.status,
            Reply::Events => 200,
        };
        let device = "/api/v1/devices/28:CD:C1:00:00:A1";
        for (method, path, text) in [
            ("GET", "/api/v1/log", ""),
            ("GET", "/api/v1/logs", ""),
            ("POST", "/api/v1/diagnostics", ""),
            ("GET", "/api/v1/adapters", ""),
            ("GET", "/api/v1/accounts", ""),
            ("GET", "/api/v1/mqtt", ""),
            ("GET", "/api/v1/radio?node=N1", ""),
            ("GET", &format!("{device}/diagnose"), ""),
            ("GET", &format!("{device}/diagnose/keys"), ""),
            ("POST", &format!("{device}/buttons"), r#"{"start":true}"#),
            ("POST", &format!("{device}/forget"), ""),
            ("POST", &format!("{device}/borrow"), "{}"),
            (
                "PATCH",
                &format!("{device}?x=1"),
                r#"{"computer":"this","name":"x"}"#,
            ),
            ("PATCH", "/api/v1/settings", r#"{"general":{}}"#),
            ("POST", "/api/v1/settings/reset", "{}"),
            ("POST", "/api/v1/pairings/export", "{}"),
            ("POST", "/api/v1/pairings/import", "{}"),
            ("POST", "/api/v1/accounts", "{}"),
            ("POST", "/api/v1/mqtt/password", "{}"),
            ("POST", "/api/v1/computers", "{}"),
            ("POST", "/api/v1/computers/join-code", ""),
            ("POST", "/api/v1/computers/leave", ""),
            ("POST", "/api/v1/scan", ""),
            ("POST", "/api/v1/pair", "{}"),
            ("POST", "/api/v1/lan/code", ""),
            ("POST", "/api/v1/nodes/N1/restart", ""),
            ("POST", "/api/v1/nodes/N1/update", ""),
            ("POST", "/api/v1/boards/E/flash", "{}"),
            ("POST", "/api/v1/serial/flash", "{}"),
            ("POST", "/api/v1/upgrade", "{}"),
            ("POST", "/api/v1/automations", "{}"),
            ("POST", "/api/v1/quick-switches", "{}"),
            ("POST", "/api/v1/rooms", "{}"),
            ("GET", "/api/v1/not-made-yet", ""),
        ] {
            assert_eq!(ask(method, path, text, false), 403, "{method} {path}");
        }
        for (method, path) in [
            ("GET", "/api/v1/state"),
            ("GET", "/api/v1/status"),
            ("GET", "/api/v1/settings"),
            ("GET", "/api/v1/events"),
        ] {
            assert_eq!(ask(method, path, "", false), 200, "{method} {path}");
        }
        // Moving a device passes; there is none here to move.
        let moved = format!("{device}/reconnect");
        assert_ne!(ask("POST", &moved, "", false), 403);
        let plays = r#"{"computer":"this"}"#;
        assert_eq!(ask("PATCH", device, plays, false), 200);
        // The same page in an administrator's browser.
        for path in ["/api/v1/log", "/api/v1/accounts", "/api/v1/adapters"] {
            assert_eq!(ask("GET", path, "", true), 200, "{path}");
        }
        // Without a token, limited whoever asks.
        let off = r#"{"advanced":{"tray_only":false}}"#;
        assert_eq!(ask("PATCH", "/api/v1/settings", off, true), 200);
        let bare = |path: &str| {
            let asked = request("GET", path, &[], "");
            answer(w.handle_from(&asked, &|| true)).status
        };
        assert_eq!(bare("/api/v1/state"), 200);
        assert_eq!(bare("/api/v1/log"), 403);
        // A wrong token is as none.
        let wrong = request("GET", "/api/v1/log", &[(TOKEN_HEADER, "0")], "");
        assert_eq!(answer(w.handle_from(&wrong, &|| true)).status, 403);
    }

    #[test]
    fn a_join_code_is_shown_once_and_never_in_the_state() {
        let w = window();
        let open = answer(w.handle(&request("POST", "/api/v1/computers/join-code", &[AUTH], "")));
        assert_eq!(open.status, 200);
        let code = body(&open)["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 24, "{code}");
        let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
        let text = String::from_utf8(state.body.clone()).unwrap();
        assert!(!text.contains(&code) && !text.contains(&code.replace('-', "")));
        let state = body(&state);
        assert!(state["computers"]["join"]["open_s"].as_u64().unwrap() > 590);
        assert_eq!(state["features"]["computers"], true);
        assert_eq!(state["computers"]["this"]["role"], "alone");

        // Bad requests, and no access without the window's token.
        let bad = request(
            "POST",
            "/api/v1/computers",
            &[AUTH],
            r#"{"code":"nope","address":"10.0.0.1"}"#,
        );
        assert_eq!(answer(w.handle(&bad)).status, 400);
        let host = request(
            "POST",
            "/api/v1/computers",
            &[AUTH],
            r#"{"code":"KQ7M-2XPA-9RTV-HC4D-W8NB","address":"pc.invalid"}"#,
        );
        let not_found = answer(w.handle(&host));
        assert_eq!(not_found.status, 409, "a name is looked up");
        assert!(String::from_utf8_lossy(&not_found.body).contains("No server called pc.invalid"));
        let not_a_name = request(
            "POST",
            "/api/v1/computers",
            &[AUTH],
            r#"{"code":"KQ7M-2XPA-9RTV-HC4D-W8NB","address":"desk pc"}"#,
        );
        assert_eq!(answer(w.handle(&not_a_name)).status, 400);
        let gone = request("DELETE", "/api/v1/computers/RC00112233445566", &[AUTH], "");
        assert_eq!(answer(w.handle(&gone)).status, 404);
        let stranger = request("POST", "/api/v1/computers/join-code", &[], "");
        assert_eq!(answer(w.handle(&stranger)).status, 401);

        let close = request("DELETE", "/api/v1/computers/join-code", &[AUTH], "");
        assert_eq!(answer(w.handle(&close)).status, 200);
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert!(state["computers"]["join"]["open_s"].is_null());
    }

    #[test]
    fn removing_a_node_and_naming_a_server_are_refused_where_they_should_be() {
        use crate::web::lan::{lan_allowed, local_only, role_allows, Role};
        use crate::web::model::Link;
        let w = window();
        let call = |method: &str, path: &str, body: &str| {
            answer(w.handle(&request(method, path, &[AUTH], body)))
        };
        let text = |a: &Answer| String::from_utf8_lossy(&a.body).into_owned();
        let forget = "/api/v1/nodes/2307530000006681/forget";

        // Only with the window's token, only by POST, never a stranger's name.
        assert_eq!(
            answer(w.handle(&request("POST", forget, &[], ""))).status,
            401
        );
        assert_eq!(call("GET", forget, "").status, 405);
        assert_eq!(call("POST", "/api/v1/nodes/AB12/forget", "").status, 404);
        assert_eq!(
            call("POST", "/api/v1/nodes/RC00112233445566/forget", "").status,
            400
        );
        assert_eq!(call("POST", "/api/v1/nodes/../forget", "").status, 404);

        // On USB: told to unplug it, and nothing is touched.
        w.shared().model().node_found("2307530000006681", Link::Usb);
        let usb = call("POST", forget, "");
        assert_eq!(usb.status, 409);
        assert!(text(&usb).contains("Unplug the node"), "{}", text(&usb));
        assert_eq!(w.shared().model().nodes.len(), 1);
        // Offline: removed, and gone from the state.
        w.shared().model().node_stopped("2307530000006681");
        assert_eq!(call("POST", forget, "").status, 200);
        assert!(body(&call("GET", "/api/v1/state", ""))["nodes"]
            .as_array()
            .unwrap()
            .is_empty());

        // Server names.
        let name = "/api/v1/computers/RC00112233445566/name";
        assert_eq!(
            call("POST", name, r#"{"name":"Den"}"#).status,
            404,
            "no such server"
        );
        assert_eq!(call("POST", name, "").status, 400);
        assert_eq!(call("POST", name, r#"{"name":"Desk\u0007"}"#).status, 400);
        assert_eq!(
            call("POST", name, &format!(r#"{{"name":"{}"}}"#, "x".repeat(65))).status,
            400
        );

        // From a phone: only an admin, and not the server's name at all.
        let node = "/api/v1/nodes/2307530000006681/forget";
        assert!(lan_allowed("POST", node) && role_allows(Role::Admin, "POST", node));
        assert!(!role_allows(Role::Operator, "POST", node));
        assert!(!role_allows(Role::ReadOnly, "POST", node));
        assert!(local_only(name));
    }

    #[test]
    fn the_api_needs_the_token() {
        let w = window();
        let none = answer(w.handle(&request("GET", "/api/v1/state", &[], "")));
        assert_eq!(none.status, 401);
        assert!(body(&none)["error"].is_string());
        let wrong = answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[(TOKEN_HEADER, "nope")],
            "",
        )));
        assert_eq!(wrong.status, 401);
        let header = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
        assert_eq!(header.status, 200);
        assert!(body(&header)["service"]["usbip"].is_boolean());
        // A tray from before a rename sends an old header name.
        for old in OLD_TOKEN_HEADERS {
            let old = answer(w.handle(&request("GET", "/api/v1/state", &[(old, TOKEN)], "")));
            assert_eq!(old.status, 200);
        }
        let status = answer(w.handle(&request("GET", "/api/v1/status", &[AUTH], "")));
        assert_eq!(body(&status)["devices"], json!([]));
        // A cookie is no way in: every server on 127.0.0.1 would be sent it.
        let cookie = format!("blueteeth_session={TOKEN}");
        let by_cookie = answer(w.handle(&request(
            "GET",
            "/api/v1/status",
            &[("Cookie", &cookie)],
            "",
        )));
        assert_eq!(by_cookie.status, 401);
        let file = answer(w.handle(&request("GET", "/app.js", &[], "")));
        assert_eq!(file.status, 200, "files need no token");
    }

    #[test]
    fn no_cookie_is_ever_set() {
        let w = window();
        for url in [
            format!("/?token={TOKEN}"),
            "/".into(),
            "/?token=nope".into(),
        ] {
            let page = answer(w.handle(&request("GET", &url, &[], "")));
            assert_eq!(page.status, 200, "the page; the token goes after the #");
            assert!(page.headers.iter().all(|(n, _)| *n != "Set-Cookie"));
        }
        let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
        assert!(state.headers.iter().all(|(n, _)| *n != "Set-Cookie"));
    }

    /// A window open to the network as `192.168.1.20:47801`.
    fn lan_window() -> Window {
        let w = window();
        w.lan.set_status(
            lan::Status {
                running: true,
                names: vec!["gaming-pc".into(), "192.168.1.20".into()],
                ..lan::Status::default()
            },
            None,
        );
        w
    }

    /// A request from another device to `192.168.1.20:47801`.
    fn lan_request(method: &str, url: &str, headers: &[(&str, &str)], body: &str) -> Incoming {
        let mut r = request(method, url, headers, body);
        r.headers[0].1 = "192.168.1.20:47801".into();
        r
    }

    const PHONE: &str = "192.168.1.30";
    const LAN_ORIGIN: (&str, &str) = ("Origin", "https://192.168.1.20:47801");

    /// Signs a phone in; its `Cookie` header.
    fn signed_in(w: &Window) -> String {
        let (code, _) = w.lan.open_code(Instant::now()).unwrap();
        let reply = answer(w.handle_lan(
            &lan_request(
                "POST",
                "/api/v1/lan/sign-in",
                &[LAN_ORIGIN],
                &format!("{{\"code\":\"{code}\"}}"),
            ),
            PHONE.parse().unwrap(),
        ));
        assert_eq!(reply.status, 200);
        let (_, cookie) = reply
            .headers
            .iter()
            .find(|(n, _)| *n == "Set-Cookie")
            .unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    /// Signs a phone in with an account of `role`; its `Cookie` header.
    fn signed_in_as(w: &Window, role: lan::Role) -> String {
        let access = {
            let access = &mut w.shared.config().settings.access;
            access.oidc.on = true;
            access.oidc.allowed = vec!["ana".into()];
            access.roles.admins = vec!["ben".into()];
            access.roles.operators.clear();
            match role {
                lan::Role::Admin => access.roles.admins.push("ana".into()),
                lan::Role::Operator => access.roles.operators.push("ana".into()),
                _ => {}
            }
            access.clone()
        };
        let secret = w
            .lan
            .add_session(
                PHONE.parse().unwrap(),
                None,
                Some(Account::oidc("ana", Vec::new(), &access)),
                role,
                Instant::now(),
                SystemTime::now(),
            )
            .unwrap();
        let cookie = lan::session_cookie(&secret);
        cookie.split(';').next().unwrap().to_owned()
    }

    #[test]
    fn the_phone_address_has_a_qr_code_for_admins() {
        let w = lan_window();
        let url = "/api/v1/lan/qr.svg?u=https%3A%2F%2F192.168.1.20%3A47801";
        // The token is needed, like the rest of the API.
        assert_eq!(answer(w.handle(&request("GET", url, &[], ""))).status, 401);
        let svg = answer(w.handle(&request("GET", url, &[AUTH], "")));
        assert_eq!(svg.status, 200);
        assert_eq!(svg.content_type, Some("image/svg+xml"));
        assert!(String::from_utf8(svg.body).unwrap().contains("<svg"));
        // Only the addresses the service lists: never other text.
        for other in [
            "/api/v1/lan/qr.svg?u=https%3A%2F%2Fevil.example%3A47801",
            "/api/v1/lan/qr.svg?u=hello",
            "/api/v1/lan/qr.svg?u=%zz",
            "/api/v1/lan/qr.svg",
        ] {
            assert_eq!(
                answer(w.handle(&request("GET", other, &[AUTH], ""))).status,
                404,
                "{other}"
            );
        }
        assert_eq!(
            answer(w.handle(&request("POST", url, &[AUTH], ""))).status,
            405
        );
        // An admin's browser gets it too, an operator's doesn't, nor does
        // one that isn't signed in.
        let phone = |headers: &[(&str, &str)]| {
            let asked = lan_request("GET", url, headers, "");
            answer(w.handle_lan(&asked, PHONE.parse().unwrap())).status
        };
        let (admin, operator) = (signed_in(&w), signed_in_as(&w, lan::Role::Operator));
        assert_eq!(phone(&[("Cookie", &admin)]), 200);
        assert_eq!(phone(&[("Cookie", &operator)]), 403);
        assert_eq!(phone(&[]), 401);
        // Images from this server are allowed by the page's rules.
        let csp = SECURITY_HEADERS[0].1;
        assert!(csp.contains("img-src 'self' data:"), "{csp}");
    }

    #[test]
    fn blueteeth_accounts_are_managed_here_and_signed_in_with_on_the_network() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let here = |method: &str, url: &str, body: &str| {
            answer(w.handle(&request(method, url, &[AUTH], body)))
        };
        assert_eq!(here("GET", accounts::API, "").status, 200);
        assert_eq!(body(&here("GET", accounts::API, ""))["accounts"], json!([]));
        assert_eq!(
            here(
                "POST",
                accounts::API,
                r#"{"user": "a b", "password": "longenough"}"#
            )
            .status,
            400
        );
        assert_eq!(
            here(
                "POST",
                accounts::API,
                r#"{"user": "ana", "password": "short"}"#
            )
            .status,
            400
        );
        // Without the shared table (no computer id in a test), nothing is
        // kept, so nothing is said to be.
        assert_eq!(
            here(
                "POST",
                accounts::API,
                r#"{"user": "ana", "password": "longenough"}"#
            )
            .status,
            503
        );
        assert_eq!(here("DELETE", "/api/v1/accounts/ana", "").status, 404);
        assert_eq!(here("PUT", accounts::API, "{}").status, 405);
        // Never from another device, even signed in.
        let lan = |method: &str, url: &str| {
            answer(w.handle_lan(&lan_request(method, url, &[LAN_ORIGIN], ""), peer)).status
        };
        assert_ne!(lan("GET", accounts::API), 200);
        assert_ne!(lan("DELETE", "/api/v1/accounts/ana"), 200);

        let post = |body: &str| {
            answer(w.handle_lan(
                &lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], body),
                peer,
            ))
        };
        let pw = r#"{"user": "ana", "password": "longenough"}"#;
        assert_eq!(post(pw).status, 404, "off");
        let on = r#"{"access": {"local": {"on": true}}}"#;
        assert_eq!(here("PATCH", "/api/v1/settings", on).status, 200);
        let state = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[], ""), peer));
        assert_eq!(
            body(&state)["accounts"],
            json!([{ "label": "Sign in with a user name", "form": accounts::SIGN_IN }])
        );
        // No such account: refused like a wrong password, no session.
        let wrong = post(pw);
        assert_eq!(wrong.status, 403);
        assert!(!wrong.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
    }

    /// Takes controllers and keyboards, and does nothing with them.
    struct NoPads;

    impl guests::PadHost for NoPads {
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn plug_pad(&self, _name: &str) -> Result<Box<dyn guests::Pad>, String> {
            Err("no controllers here".into())
        }
        fn plug_keys(&self, _name: &str) -> Result<Box<dyn guests::KeysAndMouse>, String> {
            Ok(Box::new(Self))
        }
    }

    impl guests::KeysAndMouse for NoPads {
        fn keys(&self, _held: crate::phone_keys::Keys) {}
        fn mouse(&self, _moved: crate::touchpad::MouseMove) {}
    }

    #[test]
    fn a_guest_only_plays_and_only_an_admin_lets_it_type() {
        const INVITE: &str = "/api/v1/guests/invite";
        let w = lan_window();
        guests::Guests::start(w.shared().guests(), Box::new(NoPads));
        let peer: IpAddr = PHONE.parse().unwrap();
        let ask = |cookie: &str, method: &str, url: &str, body: &str| {
            let headers = [LAN_ORIGIN, ("Cookie", cookie)];
            answer(w.handle_lan(&lan_request(method, url, &headers, body), peer))
        };
        let typing = r#"{"keyboard": true}"#;
        let reader = signed_in_as(&w, lan::Role::ReadOnly);
        assert_eq!(ask(&reader, "POST", INVITE, "").status, 403);
        let operator = signed_in_as(&w, lan::Role::Operator);
        assert_eq!(ask(&operator, "POST", INVITE, typing).status, 403);
        let invite = ask(&operator, "POST", INVITE, "");
        assert_eq!(invite.status, 200);
        let link = body(&invite)["links"][0]["url"]
            .as_str()
            .unwrap()
            .to_owned();
        let code = link.split_once("/play.html#").unwrap().1.to_owned();
        let state = body(&ask(&operator, "GET", "/api/v1/state", "")).to_string();
        assert!(state.contains("open_s") && !state.contains(&code));

        let join = json!({ "code": code, "name": "Ana" }).to_string();
        let joined = body(&ask("", "POST", guests::JOIN, &join));
        assert_eq!(joined["keyboard"], false);
        let key = joined["key"].as_str().unwrap();
        let input = json!({ "key": key }).to_string();
        assert_eq!(ask("", "POST", guests::INPUT, &input).status, 200);
        // Its key signs in to nothing.
        for cookie in [String::new(), format!("blueteeth_session={key}")] {
            assert_eq!(ask(&cookie, "GET", "/api/v1/state", "").status, 401);
            assert_eq!(ask(&cookie, "POST", INVITE, "").status, 401);
        }
        let admin = signed_in(&w);
        let invite = ask(&admin, "POST", INVITE, typing);
        assert_eq!(invite.status, 200);
    }

    #[test]
    fn a_device_cant_shut_itself_out() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let admin = signed_in(&w);
        let block = |subnet: &str| {
            let change = json!({ "network": { "block_subnets": [subnet] } }).to_string();
            let headers = [LAN_ORIGIN, ("Cookie", admin.as_str())];
            let asked = lan_request("PATCH", "/api/v1/settings", &headers, &change);
            answer(w.handle_lan(&asked, peer)).status
        };
        // Whatever network this runs on, the phone's is let in.
        let allow = json!({ "network": { "allow_subnets": ["192.168.1.0/24"] } });
        w.shared().config().patch_settings(&allow).unwrap();
        assert_eq!(block("192.168.1.0/24"), 409);
        assert_eq!(block("10.0.0.0/8"), 200);
        assert_eq!(block("nowhere"), 400);
        let odd = network_change("/api/v1/settings", b"[1]", "RC00");
        assert_eq!(odd, None);
    }

    #[test]
    fn an_account_sign_in_is_offered_only_once_set_up() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let get = |url: &str| answer(w.handle_lan(&lan_request("GET", url, &[], ""), peer));
        let refused = get("/api/v1/state");
        assert_eq!(body(&refused)["accounts"], json!([]));
        assert_eq!(get(oidc::START).status, 404);
        assert_eq!(get(oidc::BACK).status, 404);
        let post = |body: &str| {
            answer(w.handle_lan(
                &lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], body),
                peer,
            ))
        };
        assert_eq!(post(r#"{"user": "ana", "password": "pw"}"#).status, 404);
        let ldap_on = r#"{"access": {"ldap": {"on": true, "name": "Home directory",
            "url": "ldaps://dir.invalid", "user_dn": "uid={user},dc=example,dc=com",
            "allowed": ["ana"]}}}"#;
        let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], ldap_on)));
        assert_eq!(set.status, 200, "{}", String::from_utf8_lossy(&set.body));
        assert_eq!(
            body(&get("/api/v1/state"))["accounts"],
            json!([{ "label": "Sign in with Home directory", "form": accounts::SIGN_IN }])
        );
        // An empty password would bind as nobody: never sent.
        assert_eq!(post(r#"{"user": "ana", "password": ""}"#).status, 400);
        assert_eq!(post(r#"{"user": "a,b", "password": "pw"}"#).status, 400);
        // No Origin, no sign-in.
        let bare = lan_request(
            "POST",
            accounts::SIGN_IN,
            &[],
            r#"{"user": "ana", "password": "pw"}"#,
        );
        assert_eq!(answer(w.handle_lan(&bare, peer)).status, 403);
        // A directory that can't be found: no session.
        let failed = post(r#"{"user": "ana", "password": "pw"}"#);
        assert_eq!(failed.status, 502);
        assert!(!failed.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
        let off = r#"{"access": {"ldap": {"on": false}}}"#;
        assert_eq!(
            answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], off))).status,
            200
        );
        let on = r#"{"access": {"oidc": {"on": true, "name": "Authentik",
            "issuer": "https://auth.example.com/o/bt/", "client_id": "blueteeth",
            "allowed": ["group:family"]}}}"#;
        let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], on)));
        assert_eq!(set.status, 200, "{}", String::from_utf8_lossy(&set.body));
        let refused = get("/api/v1/state");
        assert_eq!(
            body(&refused)["accounts"],
            json!([{ "label": "Sign in with Authentik", "start": oidc::START }])
        );
        // A sign-in another browser started isn't ended in this one, and
        // stays for that one.
        let settings = w.shared.config().settings.access.oidc.clone();
        let (_, state) = w
            .oidc
            .start(
                &settings,
                oidc::Discovery {
                    issuer: settings.issuer.clone(),
                    authorization_endpoint: "https://auth.example.com/a".into(),
                    token_endpoint: "https://auth.invalid/t".into(),
                },
                "https://192.168.1.20:47801/back",
                false,
                Instant::now(),
            )
            .unwrap();
        let theirs = get(&format!("{}?code=c&state={state}", oidc::BACK));
        assert_eq!(theirs.status, 400);
        assert!(w.oidc.take(&state, Instant::now()).is_some());
        // Back from the provider with a state this PC never gave: no session.
        let back = get(&format!("{}?code=c&state=made-up", oidc::BACK));
        assert_eq!(back.status, 400);
        assert!(!back.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
        let said = get(&format!("{}?error=access_denied%3Cb%3E", oidc::BACK));
        assert_eq!(said.status, 403);
        let page = String::from_utf8_lossy(&said.body);
        assert!(
            page.contains("Authentik said: access_denied&lt;b&gt;"),
            "{page}"
        );
        // http:// issuers aren't taken.
        let plain = on.replace("https://auth", "http://auth");
        let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], &plain)));
        assert_eq!(set.status, 400);
    }

    #[test]
    fn one_device_starts_only_so_many_provider_sign_ins() {
        let w = lan_window();
        let on = r#"{"access": {"oidc": {"on": true, "name": "Authentik",
            "issuer": "https://auth.invalid/", "client_id": "blueteeth"}}}"#;
        let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], on)));
        assert_eq!(set.status, 200);
        let start = |from: &str| {
            let get = lan_request("GET", oidc::START, &[], "");
            answer(w.handle_lan(&get, from.parse().unwrap()))
        };
        for _ in 0..lan::IP_TRIES {
            assert_eq!(start(PHONE).status, 502, "no such provider");
        }
        let refused = start(PHONE);
        assert_eq!(refused.status, 429);
        assert!(refused.headers.iter().any(|(n, _)| *n == "Retry-After"));
        // Others still can, and nothing was paused.
        assert_eq!(start("192.168.1.31").status, 502);
        assert!(w.lan.paused_s(Instant::now()).is_none());
    }

    #[test]
    fn a_new_password_or_list_signs_out_whom_it_should_at_once() {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.start_computers(None);
        shared.start_sharing(None, None);
        shared.config().settings.access.local.on = true;
        let w = Window::new(shared, TOKEN.into(), PORT);
        w.lan.set_status(
            lan::Status {
                running: true,
                names: vec!["192.168.1.20".into()],
                ..lan::Status::default()
            },
            None,
        );
        let set = |user: &str, password: &str| {
            let body = json!({ "user": user, "password": password }).to_string();
            let set = request("POST", accounts::API, &[AUTH], &body);
            assert_eq!(answer(w.handle(&set)).status, 200);
        };
        let sign_in = |user: &str| {
            let body = json!({ "user": user, "password": "longenough" }).to_string();
            let ask = lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], &body);
            let reply = answer(w.handle_lan(&ask, PHONE.parse().unwrap()));
            assert_eq!(reply.status, 200);
            let cookie = reply.headers.iter().find(|(n, _)| *n == "Set-Cookie");
            cookie.unwrap().1.split(';').next().unwrap().to_owned()
        };
        let asks = |cookie: &str, url: &str| {
            let ask = lan_request("GET", url, &[("Cookie", cookie)], "");
            answer(w.handle_lan(&ask, PHONE.parse().unwrap())).status
        };
        let state = "/api/v1/state";
        set("ana", "longenough");
        set("ben", "longenough");
        let (ana, ben, code) = (sign_in("ana"), sign_in("ben"), signed_in(&w));
        assert_eq!(asks(&ana, "/api/v1/log?after=0"), 200);
        w.shared.config().settings.access.roles.admins = vec!["ben".into()];
        assert_eq!(asks(&ana, "/api/v1/log?after=0"), 403, "only looks now");
        assert_eq!(asks(&ben, "/api/v1/log?after=0"), 200);
        set("ana", "another one");
        assert_eq!(asks(&ana, state), 401);
        assert_eq!(asks(&ben, state), 200);
        w.shared.computers().set_account("ben", None);
        assert_eq!(asks(&ben, state), 401);
        assert_eq!(asks(&code, state), 200, "no account's");
    }

    #[test]
    fn an_account_with_an_at_sign_can_be_removed() {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.start_computers(None);
        shared.start_sharing(None, None);
        let w = Window::new(shared, TOKEN.into(), PORT);
        let ask = |method: &str, url: &str, body: &str| {
            answer(w.handle(&request(method, url, &[AUTH], body)))
        };
        let ana = r#"{"user": "ana@home", "password": "longenough"}"#;
        assert_eq!(ask("POST", accounts::API, ana).status, 200);
        // As the page's encodeURIComponent writes it.
        let removed = ask("DELETE", "/api/v1/accounts/ana%40home", "");
        assert_eq!(removed.status, 200);
        assert_eq!(body(&removed)["accounts"], json!([]));
    }

    #[test]
    fn a_shared_state_shows_the_sign_ins_to_admins_only() {
        let w = lan_window();
        let cookie = signed_in_as(&w, lan::Role::Operator);
        let id = {
            let cookies = [cookie.as_str()];
            let phone = PHONE.parse().unwrap();
            w.lan
                .session(&cookies, phone, Instant::now(), SystemTime::now())
                .unwrap()
        };
        w.lan.open_code(Instant::now()).unwrap();
        // This PC's window first, then the phone's, from the same state.
        for _ in 0..2 {
            let pc = w.recent_state_for(&Asker::Pc);
            assert_eq!(pc["lan"]["sessions"][0]["id"], id.as_str());
            assert!(pc["lan"]["code_open_s"].is_u64());
            let phone = w.recent_state_for(&Asker::Lan(id.clone()));
            assert_eq!(phone["lan"]["here"], "lan");
            assert_eq!(phone["lan"]["session"], id.as_str());
            // Its own account only.
            assert!(phone["lan"]["account"].is_string());
            let role = w.lan.role_of(&id, SystemTime::now());
            assert_eq!(phone["lan"]["role"], json!(role));
            assert_eq!(pc["lan"]["role"], Value::Null);
            assert_eq!(phone["lan"]["account"], pc["lan"]["sessions"][0]["account"]);
            for hidden in ["sessions", "code_open_s", "paused_s"] {
                assert!(phone["lan"].get(hidden).is_none(), "{hidden}");
            }
        }
        // An admin's gets them, and an operator's still doesn't after it.
        let admin = signed_in(&w);
        let admin = w
            .lan
            .session(
                &[admin.as_str()],
                PHONE.parse().unwrap(),
                Instant::now(),
                SystemTime::now(),
            )
            .unwrap();
        let shown = w.recent_state_for(&Asker::Lan(admin));
        assert_eq!(shown["lan"]["sessions"].as_array().unwrap().len(), 2);
        let phone = w.recent_state_for(&Asker::Lan(id.clone()));
        assert!(phone["lan"].get("sessions").is_none());
        // One whose session has ended is no admin.
        let gone = w.recent_state_for(&Asker::Lan("gone".into()));
        assert!(gone["lan"].get("sessions").is_none());
        for own in ["lan", "update"] {
            assert!(w.shared.recent_state().get(own).is_none(), "{own}");
        }
    }

    #[test]
    fn a_stream_shows_what_a_request_changed_at_once() {
        let w = window();
        let slots = |w: &Window| w.recent_state_for(&Asker::Pc)["players"]["slots"].clone();
        assert_eq!(slots(&w), 4);
        let body = r#"{"players": {"slots": 8}}"#;
        let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], body)));
        assert_eq!(set.status, 200);
        assert_eq!(slots(&w), 8);
    }

    /// Windows only: the folder is made here, and there its permissions are
    /// this administrator's.
    #[cfg(windows)]
    #[test]
    fn the_windows_files_come_from_a_folder_on_this_pc_only() {
        let dir = std::env::temp_dir().join(format!("bt-window-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "edited").unwrap();
        std::fs::write(dir.join("app.js"), "edited").unwrap();
        std::fs::write(dir.join("other.js"), "edited").unwrap();
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let page = |url: &str| answer(w.handle(&request("GET", url, &[], "")));
        let set = |folder: &str| {
            let patch = json!({"advanced": {"window_files": folder}}).to_string();
            answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], &patch))).status
        };
        let built_in = page("/").body;
        assert_eq!(set("nowhere"), 400);
        assert_eq!(page("/").body, built_in);

        assert_eq!(set(&dir.to_string_lossy()), 200);
        assert_eq!(page("/").body, b"edited");
        assert_eq!(page("/app.css").status, 404, "not there");
        assert_eq!(page("/other.js").status, 404, "none of the window's");
        std::fs::write(dir.join("app.js"), "again").unwrap();
        assert_eq!(page("/app.js").body, b"again", "read each time");
        // Another device: those built in, and it can't set it.
        let lan = |url: &str| answer(w.handle_lan(&lan_request("GET", url, &[], ""), peer));
        assert_eq!(lan("/").body, built_in);
        let cookie = signed_in(&w);
        let headers = [("Cookie", cookie.as_str()), LAN_ORIGIN];
        let off = r#"{"advanced":{"window_files":""}}"#;
        let refused = lan_request("PATCH", "/api/v1/settings", &headers, off);
        assert_eq!(answer(w.handle_lan(&refused, peer)).status, 403);

        // The way back from a page that doesn't work.
        assert_eq!(page("/?built-in").body, built_in);
        assert_eq!(page("/app.css").status, 200);
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["service"]["window_files"]["paused"], true);
        let go = |route: &str| {
            let to = json!({ "route": route }).to_string();
            answer(w.handle(&request("POST", GO, &[AUTH], &to))).status
        };
        assert_eq!((go("/pair"), go("//evil.example")), (200, 400));
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["service"]["go"], json!({"n": 1, "route": "/pair"}));
        assert_eq!(set(""), 200);
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["service"]["window_files"], Value::Null);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_network_needs_a_sign_in_and_its_own_host_and_origin() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        // The page itself, yes; the API, not without a session.
        assert_eq!(
            answer(w.handle_lan(&lan_request("GET", "/", &[], ""), peer)).status,
            200
        );
        let refused = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[], ""), peer));
        assert_eq!(refused.status, 401);
        assert_eq!(body(&refused)["sign_in"], true);
        // Not the window token either.
        let refused = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[AUTH], ""), peer));
        assert_eq!(refused.status, 401);
        // The local host or another one, refused.
        for host in [
            "127.0.0.1:47800",
            "127.0.0.1:47801",
            "192.168.1.20:47800",
            "evil.example:47801",
        ] {
            let mut r = lan_request("GET", "/", &[], "");
            r.headers[0].1 = host.into();
            assert_eq!(answer(w.handle_lan(&r, peer)).status, 403, "{host}");
        }

        let cookie = signed_in(&w);
        let with = |method: &str, url: &str, extra: &[(&str, &str)], body: &str| {
            let mut headers = vec![("Cookie", cookie.as_str())];
            headers.extend_from_slice(extra);
            answer(w.handle_lan(&lan_request(method, url, &headers, body), peer))
        };
        let state = with("GET", "/api/v1/state", &[], "");
        assert_eq!(state.status, 200);
        let lan = &body(&state)["lan"];
        assert_eq!(lan["here"], "lan");
        assert_eq!(lan["sessions"][0]["id"], lan["session"], "an admin's");
        // Changes need the HTTPS origin.
        assert_eq!(with("PATCH", "/api/v1/settings", &[], "{}").status, 403);
        // What this PC signs and where a password goes: only on this PC.
        for body in [
            r#"{"advanced": {"firmware_file": "x.uf2"}}"#,
            r#"{"roaming": {"grace_s": 5}, "mqtt": {"tls": false}}"#,
            r#"{"access": {"oidc": {"allowed": ["me@example.com"]}}}"#,
        ] {
            let refused = with("PATCH", "/api/v1/settings", &[LAN_ORIGIN], body);
            assert_eq!(refused.status, 403, "{body}");
        }
        let taken = r#"{"roaming": {"grace_s": 5}}"#;
        let taken = with("PATCH", "/api/v1/settings", &[LAN_ORIGIN], taken);
        assert_eq!(taken.status, 200);
        let flash = with("POST", "/api/v1/serial/flash", &[LAN_ORIGIN], "{}");
        assert_eq!(flash.status, 403);
        assert_eq!(
            with(
                "PATCH",
                "/api/v1/settings",
                &[("Origin", "http://192.168.1.20:47801")],
                "{}"
            )
            .status,
            403
        );
        assert_eq!(
            with(
                "PATCH",
                "/api/v1/settings",
                &[("Origin", "https://evil.example")],
                "{}"
            )
            .status,
            403
        );
        let changed = with(
            "PATCH",
            "/api/v1/settings",
            &[LAN_ORIGIN],
            r#"{"general":{"theme":"light"}}"#,
        );
        assert_eq!(changed.status, 200, "{:?}", body(&changed));

        // Signing out ends the session and clears the cookie.
        let out = with("POST", "/api/v1/lan/sign-out", &[LAN_ORIGIN], "");
        assert_eq!(out.status, 200);
        assert!(out
            .headers
            .iter()
            .any(|(n, v)| *n == "Set-Cookie" && v.contains("Max-Age=0")));
        assert_eq!(with("GET", "/api/v1/state", &[], "").status, 401);
    }

    #[test]
    fn what_only_this_pc_may_do_is_refused_over_the_network() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let cookie = signed_in(&w);
        for (method, url) in [
            ("POST", "/api/v1/pairings/export"),
            ("GET", "/api/v1/adapters"),
            ("POST", "/api/v1/adapters/0123456789ab/use"),
            ("POST", "/api/v1/adapters/0123456789ab/stop"),
            ("POST", "/api/v1/adapters/0123456789ab/remove"),
            ("POST", "/api/v1/adapters/0123456789ab/restart"),
            ("POST", "/api/v1/pairings/import"),
            ("POST", "/api/v1/settings/reset"),
            ("POST", "/api/v1/boards/E/flash"),
            ("POST", "/api/v1/computers"),
            ("POST", "/api/v1/computers/join-code"),
            ("DELETE", "/api/v1/computers/0123456789abcdef"),
            ("POST", "/api/v1/somewhere-new"),
        ] {
            let reply = answer(w.handle_lan(
                &lan_request(method, url, &[("Cookie", &cookie), LAN_ORIGIN], "{}"),
                peer,
            ));
            assert_eq!(reply.status, 403, "{method} {url}");
            assert_eq!(body(&reply)["error"], "Only on this PC", "{method} {url}");
        }
        // Without a session too, and before anything else.
        let reply = answer(w.handle_lan(
            &lan_request("POST", "/api/v1/settings/reset", &[LAN_ORIGIN], ""),
            peer,
        ));
        assert_eq!(reply.status, 403);
    }

    #[test]
    fn an_admin_on_another_device_signs_others_in() {
        let w = lan_window();
        let peer: IpAddr = PHONE.parse().unwrap();
        let sign_in = |digits: &str| {
            answer(w.handle_lan(
                &lan_request(
                    "POST",
                    "/api/v1/lan/sign-in",
                    &[LAN_ORIGIN],
                    &format!("{{\"code\":\"{digits}\"}}"),
                ),
                peer,
            ))
        };
        let cookie_of = |reply: &Answer| {
            let (_, set) = reply
                .headers
                .iter()
                .find(|(n, _)| *n == "Set-Cookie")
                .unwrap();
            set.split(';').next().unwrap().to_owned()
        };
        let code = answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
        let first = cookie_of(&sign_in(body(&code)["code"].as_str().unwrap()));
        let ask = |method: &str, url: &str, headers: &[(&str, &str)]| {
            answer(w.handle_lan(&lan_request(method, url, headers, ""), peer))
        };

        // That browser shows a code, which signs in another.
        let signed_in = [("Cookie", first.as_str()), LAN_ORIGIN];
        let code = ask("POST", "/api/v1/lan/code", &signed_in);
        assert_eq!(code.status, 200);
        assert_eq!(sign_in(body(&code)["code"].as_str().unwrap()).status, 200);
        let lan = body(&ask("GET", "/api/v1/state", &signed_in))["lan"].clone();
        assert_eq!(lan["here"], "lan");
        assert_eq!(lan["sessions"].as_array().unwrap().len(), 2);

        // And signs it out again.
        let other = lan["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] != lan["session"])
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let url = format!("/api/v1/lan/sessions/{other}");
        assert_eq!(ask("DELETE", &url, &signed_in).status, 200);

        // Not without a session, nor from another site.
        assert_eq!(ask("POST", "/api/v1/lan/code", &[LAN_ORIGIN]).status, 401);
        let elsewhere = [
            ("Cookie", first.as_str()),
            ("Origin", "https://evil.example"),
        ];
        assert_eq!(ask("POST", "/api/v1/lan/code", &elsewhere).status, 403);
    }

    #[test]
    fn this_pc_shows_the_code_and_signed_in_devices() {
        let w = lan_window();
        // Signing in is only over the network.
        let local = answer(w.handle(&request(
            "POST",
            "/api/v1/lan/sign-in",
            &[AUTH],
            r#"{"code":"123456"}"#,
        )));
        assert_eq!(local.status, 404);
        // The code is asked for with the token, and shown only in the answer.
        assert_eq!(
            answer(w.handle(&request("POST", "/api/v1/lan/code", &[], ""))).status,
            401
        );
        let code = answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
        assert_eq!(code.status, 200);
        let digits = body(&code)["code"].as_str().unwrap().to_owned();
        let state = w.state_json();
        assert!(!state.to_string().contains(&digits));
        assert_eq!(state["lan"]["code_open_s"], 120);
        assert_eq!(state["lan"]["here"], "pc");

        let reply = answer(w.handle_lan(
            &lan_request(
                "POST",
                "/api/v1/lan/sign-in",
                &[
                    LAN_ORIGIN,
                    ("User-Agent", "Mozilla/5.0 (Linux; Android 15) Chrome/131.0"),
                ],
                &format!("{{\"code\":\"{digits}\"}}"),
            ),
            PHONE.parse().unwrap(),
        ));
        assert_eq!(reply.status, 200);
        let sessions = w.state_json()["lan"]["sessions"].clone();
        assert_eq!(sessions[0]["agent"], "Chrome on Android");
        assert_eq!(sessions[0]["ip"], PHONE);
        let id = sessions[0]["id"].as_str().unwrap();
        let removed = answer(w.handle(&request(
            "DELETE",
            &format!("/api/v1/lan/sessions/{id}"),
            &[AUTH],
            "",
        )));
        assert_eq!(removed.status, 200);
        assert_eq!(w.state_json()["lan"]["sessions"], json!([]));

        // A wrong code says how many tries are left.
        answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
        let wrong = answer(w.handle_lan(
            &lan_request(
                "POST",
                "/api/v1/lan/sign-in",
                &[LAN_ORIGIN],
                r#"{"code":"abc"}"#,
            ),
            PHONE.parse().unwrap(),
        ));
        assert_eq!(wrong.status, 403);
        assert!(body(&wrong)["error"]
            .as_str()
            .unwrap()
            .contains("4 more tries"));
    }

    #[test]
    fn requests_are_screened_before_their_body() {
        let w = window();
        let mut stranger = request("POST", "/api/v1/settings", &[], "");
        stranger.body.clear();
        let screened = |r: &Incoming| w.screen(r, &|| false).map_err(|refused| refused.status);
        assert_eq!(screened(&stranger), Err(401));
        let mut rebound = request("GET", "/", &[], "");
        rebound.headers[0].1 = "rebound.example:47800".into();
        assert_eq!(screened(&rebound), Err(403));
        let settings = request("PATCH", "/api/v1/settings", &[AUTH], "");
        assert_eq!(screened(&settings), Ok(Asker::Pc));
        assert!(screened(&request("GET", "/app.js", &[], "")).is_ok());
    }

    #[test]
    fn places_are_limited_and_given_back() {
        let count = Arc::new(AtomicUsize::new(0));
        let taken: Vec<Slot> = (0..3).map(|_| Slot::take(&count, 3).unwrap()).collect();
        assert!(Slot::take(&count, 3).is_none(), "full");
        drop(taken);
        assert_eq!(count.load(Ordering::Acquire), 0);
        let w = window();
        let streams: Vec<Slot> = (0..MAX_STREAMS).map(|_| w.stream_slot().unwrap()).collect();
        assert!(w.stream_slot().is_none());
        drop(streams);
        assert!(w.stream_slot().is_some());
    }

    #[test]
    fn other_devices_never_take_this_pcs_streams() {
        let w = window();
        // One device has its share only.
        let first: Vec<_> = (0..MAX_STREAMS_PER_SESSION)
            .map(|_| w.lan_stream_slot("phone").unwrap())
            .collect();
        assert!(w.lan_stream_slot("phone").is_none());
        // Many devices fill their own pool, not the PC's.
        let others: Vec<_> = (0..MAX_LAN_STREAMS)
            .filter_map(|n| w.lan_stream_slot(&format!("d{n}")))
            .collect();
        assert_eq!(first.len() + others.len(), MAX_LAN_STREAMS);
        assert!(w.lan_stream_slot("late").is_none());
        let pc: Vec<Slot> = (0..MAX_STREAMS).map(|_| w.stream_slot().unwrap()).collect();
        drop((first, others, pc));
        assert!(w.lan_stream_slot("phone").is_some());
    }

    #[test]
    fn routes() {
        assert_eq!(route("GET", "/api/v1/state"), Route::State);
        assert_eq!(route("POST", "/api/v1/state"), Route::WrongMethod);
        assert_eq!(route("GET", "/api/v1/log?after=12"), Route::Log(12));
        assert_eq!(route("GET", "/api/v1/log"), Route::Log(0));
        assert_eq!(route("PATCH", "/api/v1/settings"), Route::PatchSettings);
        assert_eq!(
            route("PATCH", "/api/v1/devices/aa:bb:cc:dd:ee:ff"),
            Route::PatchDevice("AA:BB:CC:DD:EE:FF".into())
        );
        assert_eq!(route("PATCH", "/api/v1/devices/nope"), Route::NotFound);
        assert_eq!(
            route("POST", "/api/v1/devices/aa:BB:CC:DD:EE:FF/forget"),
            Route::ForgetDevice("AA:BB:CC:DD:EE:FF".into())
        );
        assert_eq!(
            route("POST", "/api/v1/devices/nope/forget"),
            Route::NotFound
        );
        assert_eq!(route("POST", "/api/v1/scan"), Route::StartScan);
        assert_eq!(route("DELETE", "/api/v1/scan"), Route::StopScan);
        assert_eq!(route("DELETE", "/api/v1/scan/results"), Route::ClearScan);
        assert_eq!(route("GET", "/api/v1/scan/results"), Route::WrongMethod);
        assert_eq!(route("POST", "/api/v1/pair"), Route::Pair);
        assert_eq!(route("DELETE", "/api/v1/pair"), Route::DismissPair);
        assert_eq!(route("POST", "/api/v1/pair/input"), Route::PairInput);
        assert_eq!(route("GET", "/api/v1/pair/input"), Route::WrongMethod);
        assert_eq!(
            route("POST", "/api/v1/nodes/N1/settings"),
            Route::NodeSettings("N1".into())
        );
        assert_eq!(
            route("POST", "/api/v1/nodes/N1/identify"),
            Route::IdentifyNode("N1".into())
        );
        assert_eq!(
            route("POST", "/api/v1/nodes/N1/restart"),
            Route::RestartNode("N1".into())
        );
        assert_eq!(route("POST", "/api/v1/nodes/a.b/restart"), Route::NotFound);
        assert_eq!(
            route("POST", "/api/v1/nodes/N1/identity"),
            Route::NodeIdentity("N1".into())
        );
        assert_eq!(
            route("GET", "/api/v1/nodes/N1/identity"),
            Route::WrongMethod
        );
        assert_eq!(route("POST", "/api/v1/nodes/a.b/identity"), Route::NotFound);
        assert_eq!(
            route("POST", "/api/v1/nodes/2307/update"),
            Route::UpdateNode("2307".into())
        );
        assert_eq!(
            route("POST", "/api/v1/boards/e/flash"),
            Route::FlashBoard("E".into())
        );
        assert_eq!(route("GET", "/api/v1/boards/E/flash"), Route::WrongMethod);
        assert_eq!(route("POST", "/api/v1/boards/E:/flash"), Route::NotFound);
        assert_eq!(route("POST", "/api/v1/boards/../flash"), Route::NotFound);
        assert_eq!(route("GET", "/api/v1/pair"), Route::WrongMethod);
        assert_eq!(route("GET", "/api/v1/events"), Route::Events);
        assert_eq!(
            route("GET", "/api/v1/signal?device=aa:bb:cc:dd:ee:ff"),
            Route::Signal(Some("AA:BB:CC:DD:EE:FF".into()))
        );
        assert_eq!(
            route("GET", "/api/v1/signal?device=AA%3ABB%3acc%3ADD%3AEE%3AFF"),
            Route::Signal(Some("AA:BB:CC:DD:EE:FF".into()))
        );
        assert_eq!(route("GET", "/api/v1/signal"), Route::Signal(None));
        assert_eq!(
            route("GET", "/api/v1/signal?device=nope"),
            Route::Signal(None)
        );
        assert_eq!(route("POST", "/api/v1/signal"), Route::WrongMethod);
        assert_eq!(route("GET", "/api/v1/other"), Route::NotFound);
        assert!(matches!(route("GET", "/?token=x"), Route::Asset(a) if a.path == "/index.html"));
        assert!(matches!(route("GET", "/pages/log.js"), Route::Asset(_)));
        assert_eq!(route("POST", "/index.html"), Route::WrongMethod);
        assert_eq!(route("GET", "/secret.txt"), Route::NotFound);
    }

    #[test]
    fn settings_round_trip_and_bad_changes_are_refused() {
        let w = window();
        let patched = answer(w.handle(&request(
            "PATCH",
            "/api/v1/settings",
            &[AUTH],
            r#"{"general":{"theme":"light"}}"#,
        )));
        assert_eq!(patched.status, 200);
        assert_eq!(body(&patched)["applies"], "now");
        let got = answer(w.handle(&request("GET", "/api/v1/settings", &[AUTH], "")));
        assert_eq!(body(&got)["general"]["theme"], "light");

        let bad = answer(w.handle(&request(
            "PATCH",
            "/api/v1/settings",
            &[AUTH],
            r#"{"general":{"theme":"purple"}}"#,
        )));
        assert_eq!(bad.status, 400);
        assert!(body(&bad)["error"]
            .as_str()
            .unwrap()
            .contains("general.theme"));
        let not_json = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], "{")));
        assert_eq!(not_json.status, 400);

        let device = answer(w.handle(&request(
            "PATCH",
            "/api/v1/devices/aa:bb:cc:dd:ee:01",
            &[AUTH],
            r#"{"player":"1"}"#,
        )));
        assert_eq!(device.status, 200);
        let device = body(&device);
        assert_eq!(device["applies"], "now");
        assert_eq!(device["device"]["address"], "AA:BB:CC:DD:EE:01");
        assert_eq!(device["device"]["settings"]["player"], "1");
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["players"]["assigned"]["1"], "AA:BB:CC:DD:EE:01");
    }

    #[test]
    fn node_wifi_is_sent_only_to_a_node_on_usb_with_new_firmware() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/wifi";
        let join = r#"{"ssid": "Home", "password": "secret-pass"}"#;
        let post = |body: &str| answer(w.handle(&request("POST", url, &[AUTH], body)));

        assert_eq!(route("POST", url), Route::SetNodeWifi("N1".into()));
        assert_eq!(route("DELETE", url), Route::ForgetNodeWifi("N1".into()));
        assert_eq!(route("GET", url), Route::WrongMethod);
        assert_eq!(route("POST", "/api/v1/nodes/a.b/wifi"), Route::NotFound);

        let away = post(join);
        assert_eq!(away.status, 409);
        assert_eq!(
            body(&away)["error"],
            "Plug the node into this PC by USB to set up Wi-Fi"
        );

        let (outputs, sent) = std::sync::mpsc::channel();
        shared.node_attached("N1", outputs);
        shared.model().node_found("N1", Link::Usb);
        assert_eq!(post(join).status, 409, "no HELLO yet");
        shared.model().node_hello("N1", [0, 8, 1], 1, 5);
        let old = post(join);
        assert_eq!(old.status, 409);
        assert!(body(&old)["error"].as_str().unwrap().contains("0.8.2"));

        shared.model().node_hello("N1", [0, 8, 2], 1, 5);
        assert_eq!(post("{").status, 400);
        assert_eq!(post(r#"{"ssid": "Home"}"#).status, 400);
        assert_eq!(post(r#"{"ssid": "", "password": ""}"#).status, 400);
        assert_eq!(post(r#"{"ssid": "Home", "password": "short"}"#).status, 400);
        assert!(
            sent.try_recv().is_err(),
            "nothing sent for refused requests"
        );

        let ok = post(join);
        assert_eq!(ok.status, 202);
        assert_eq!(body(&ok), json!({"sent": true}));
        assert!(!String::from_utf8_lossy(&ok.body).contains("secret"));
        let message = sent.try_recv().unwrap();
        assert!(!format!("{message:?}").contains("secret"), "not in Debug");
        let mut payload = vec![4];
        payload.extend_from_slice(b"Home");
        payload.push(11);
        payload.extend_from_slice(b"secret-pass");
        assert_eq!(message.kind(), 0x72);
        assert_eq!(message.encode().unwrap(), payload);
        assert_eq!(
            post(r#"{"ssid": "Cafe", "password": ""}"#).status,
            202,
            "open network"
        );
        let _ = sent.try_recv();

        let forget = answer(w.handle(&request("DELETE", url, &[AUTH], "")));
        assert_eq!(forget.status, 202);
        assert_eq!(sent.try_recv().unwrap().encode().unwrap(), vec![0, 0]);

        shared.model().node_found("N1", Link::Wifi);
        assert_eq!(post(join).status, 409, "only over USB");
        let unauthorised = answer(w.handle(&request("POST", url, &[], join)));
        assert_eq!(unauthorised.status, 401);
    }

    #[test]
    fn the_phone_set_up_password_is_shown_only_when_asked_for() {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let dir = std::env::temp_dir().join(format!("blueteeth-phone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let keys = Arc::new(crate::tunnel::keys::KeyStore::new(dir.clone()));
        shared.start_computers(Some(keys.clone()));
        shared
            .model()
            .node_found("N1", crate::web::model::Link::Usb);
        let w = Window::new(shared, TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/wifi/phone";
        let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));

        // Every role may send a GET (lan.rs), so it isn't one.
        assert_eq!(route("GET", url), Route::WrongMethod);
        assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
        assert_eq!(post().status, 409, "the node hasn't said it");

        let password = WifiPassword::new(b"abcd-efgh-jkmn".to_vec());
        keys.keep_setup_network("N1", "Blueteeth-setup-00N1", &password)
            .unwrap();
        assert_eq!(
            body(&post()),
            json!({"ssid": "Blueteeth-setup-00N1", "password": "abcd-efgh-jkmn"})
        );
        let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
        assert!(!String::from_utf8_lossy(&state.body).contains("abcd-efgh"));

        keys.forget("N1").unwrap();
        assert_eq!(post().status, 409, "gone with the node");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn node_wifi_scan_is_sent_only_to_a_node_whose_firmware_takes_it() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/wifi/scan";
        let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));

        assert_eq!(route("POST", url), Route::ScanNodeWifi("N1".into()));
        assert_eq!(route("GET", url), Route::WrongMethod);
        assert_eq!(
            route("POST", "/api/v1/nodes/a.b/wifi/scan"),
            Route::NotFound
        );
        assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);

        assert_eq!(post().status, 409, "not connected");
        let (outputs, sent) = std::sync::mpsc::channel();
        shared.node_attached("N1", outputs);
        shared.model().node_found("N1", Link::Usb);
        assert_eq!(post().status, 409, "no HELLO yet");
        shared.model().node_hello("N1", [0, 8, 2], 1, 5);
        let old = post();
        assert_eq!(old.status, 409);
        assert_eq!(
            body(&old)["error"],
            "Update the node to firmware 0.8.3 to scan"
        );
        assert!(sent.try_recv().is_err());

        shared.model().node_hello("N1", [0, 8, 3], 1, 5);
        let ok = post();
        assert_eq!(ok.status, 202);
        assert_eq!(body(&ok), json!({"scanning": true}));
        assert_eq!(sent.try_recv().unwrap(), Message::WifiScan);
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["nodes"][0]["wifi_scan"]["scanning"], true);

        shared.model().node_found("N1", Link::Wifi);
        shared.model().node_hello("N1", [0, 21, 0], 1, 5);
        assert_eq!(
            body(&post())["error"],
            "Update the node to firmware 0.21.1 to scan over Wi-Fi, or plug it in by USB"
        );
        assert!(sent.try_recv().is_err());
        shared.model().node_hello("N1", [0, 21, 1], 1, 5);
        assert_eq!(post().status, 202, "over Wi-Fi too");
        assert_eq!(sent.try_recv().unwrap(), Message::WifiScan);
    }

    #[test]
    fn another_server_may_pass_on_node_pairing_and_adapter_actions_only() {
        let w = window();
        // Pairing actions run here (and say why they can't: no node).
        let (status, _) = w.forwarded("POST", "/api/v1/scan", b"{\"nodes\": [\"N1\"]}".to_vec());
        assert_eq!(status, 409);
        for path in ["/api/v1/scan", "/api/v1/scan/results"] {
            let (status, _) = w.forwarded("DELETE", path, Vec::new());
            assert_eq!(status, 200, "{path}");
        }
        let (status, _) = w.forwarded("DELETE", "/api/v1/pair", Vec::new());
        assert_ne!(status, 403);
        // This PC's adapters (one that isn't there can't be restarted).
        let (status, _) = w.forwarded("GET", "/api/v1/adapters", Vec::new());
        assert_eq!(status, 200);
        let (status, _) = w.forwarded("POST", "/api/v1/adapters/0123456789ab/restart", Vec::new());
        assert_eq!(status, 409);
        // Upgrading it (a test program wasn't installed, so it says it can't).
        let (status, said) = w.forwarded("POST", "/api/v1/upgrade", b"{}".to_vec());
        assert_eq!(status, 409, "{}", String::from_utf8_lossy(&said));
        // Nothing else: not every server from another one either.
        let (status, _) = w.forwarded("POST", "/api/v1/upgrade/all", b"{}".to_vec());
        assert_eq!(status, 403);
        let (status, _) = w.forwarded("PATCH", "/api/v1/settings", b"{}".to_vec());
        assert_eq!(status, 403);
        let (status, _) = w.forwarded("POST", "/api/v1/accounts", b"{}".to_vec());
        assert_eq!(status, 403);
    }

    #[test]
    fn a_client_passes_on_only_what_its_window_does() {
        let w = window();
        let pad = "/api/v1/devices/28:CD:C1:00:00:A1";
        for (method, path) in [
            ("POST", "/api/v1/upgrade"),
            ("POST", "/api/v1/UPGRADE?x=1"),
            ("POST", CODE_CHECK),
            ("GET", "/api/v1/adapters"),
            ("POST", "/api/v1/adapters/0123456789ab/use"),
            ("GET", "/api/v1/log?after=0"),
            ("GET", "/api/v1/logs/2026-12-25"),
            ("POST", "/api/v1/diagnostics"),
            ("POST", "/api/v1/scan"),
            ("POST", "/api/v1/pair"),
            ("POST", "/api/v1/pair/input"),
            ("POST", "/api/v1/nodes/N1/update"),
            ("POST", "/api/v1/nodes/N1/wifi"),
            ("POST", "/api/v1/nodes/N1/bluetooth"),
            ("POST", "/api/v1/nodes/N1/identify"),
            ("POST", &format!("{pad}/forget")),
            ("POST", &format!("{pad}/buttons")),
            ("GET", "/api/v1/settings"),
        ] {
            let (status, said) = w.forwarded_by_client(method, path, b"{}".to_vec());
            assert_eq!(status, 403, "{method} {path}");
            assert!(String::from_utf8_lossy(&said).contains("only a server"));
        }
        for (method, path) in [
            ("POST", format!("{pad}/identify")),
            ("POST", "/api/v1/automations/asks/0000000a".into()),
            ("GET", format!("/api/v1/signal?device={}", &pad[16..])),
            ("GET", format!("{pad}/diagnose")),
            ("GET", format!("{pad}/diagnose/keys")),
        ] {
            let (status, _) = w.forwarded_by_client(method, &path, br#"{"yes":true}"#.to_vec());
            assert_ne!(status, 403, "{method} {path}");
        }
    }

    #[test]
    fn upgrading_is_for_admins_and_takes_nothing_from_the_request() {
        use crate::web::lan::{lan_allowed, role_allows, Role};
        let w = window();
        for path in ["/api/v1/upgrade", "/api/v1/upgrade/all"] {
            assert_eq!(route("GET", path), Route::WrongMethod);
            let no_token = answer(w.handle(&request("POST", path, &[], "{}")));
            assert_eq!(no_token.status, 401, "{path}");
            assert!(lan_allowed("POST", path));
            assert!(role_allows(Role::Admin, "POST", path));
            assert!(!role_allows(Role::Operator, "POST", path));
            assert!(!role_allows(Role::ReadOnly, "POST", path));
            assert!(!client_may_ask("POST", path));
            // Whatever the body says, the answer is about this server.
            for body in ["", "nonsense", r#"{"url": "https://evil.example/x"}"#] {
                let said = answer(w.handle(&request("POST", path, &[AUTH], body)));
                assert_eq!(said.status, 409, "{path} {body}");
            }
        }
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        let upgrade = &state["update"]["upgrade"];
        assert!(upgrade["why_not"].is_string());
        assert_eq!(upgrade["one"], Value::Null);
        assert_eq!(upgrade["all"], Value::Null);
    }

    #[test]
    fn a_node_on_usb_has_no_home_server() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let home = |body: &str| {
            answer(w.handle(&request("POST", "/api/v1/nodes/N1/settings", &[AUTH], body)))
        };
        shared.model().node_found("N1", Link::Usb);
        let usb = home(r#"{"home": "RC0000000000000B"}"#);
        assert_eq!(usb.status, 409);
        assert!(body(&usb)["error"].as_str().unwrap().contains("on USB"));
        // Any server stays possible (it is what USB means).
        assert_eq!(home(r#"{"home": null}"#).status, 200);
        // On Wi-Fi the choice is checked against the cluster instead.
        shared.model().node_found("N1", Link::Wifi);
        let wifi = home(r#"{"home": "RC0000000000000B"}"#);
        assert_eq!(wifi.status, 409);
        assert!(body(&wifi)["error"]
            .as_str()
            .unwrap()
            .contains("isn't in the cluster"));
    }

    #[test]
    fn soloing_switches_every_node_here_and_ending_it_puts_them_back() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let mut sent = Vec::new();
        for node in ["A", "B", "C"] {
            let (outputs, got) = std::sync::mpsc::channel();
            shared.node_attached(node, outputs);
            shared.model().node_found(node, Link::Wifi);
            shared.model().node_hello(node, [0, 9, 2], 1, 5);
            sent.push(got);
        }
        shared.config().set_node_bluetooth("C", false);
        for (node, on) in [("A", true), ("B", true), ("C", false)] {
            assert_eq!(shared.bluetooth_state(node, on), None);
        }
        // What each node is asked, and answers.
        let asked = || {
            let all = ["A", "B", "C"].iter().zip(&sent).map(|(node, got)| {
                let last = got.try_iter().filter_map(|m| match m {
                    Message::BluetoothSet { enabled } => Some(enabled),
                    _ => None,
                });
                let last = last.last();
                if let Some(on) = last {
                    assert_eq!(shared.bluetooth_state(node, on), None);
                }
                last
            });
            all.collect::<Vec<_>>()
        };
        let post = |path: &str, body: &str| {
            let url = format!("/api/v1/nodes/{path}");
            answer(w.handle(&request("POST", &url, &[AUTH], body))).status
        };
        let (on, off) = (Some(true), Some(false));
        assert_eq!(post("X/solo", r#"{"on": true}"#), 404);
        assert_eq!(post("A/solo", "{}"), 400);
        assert_eq!(post("A/solo", r#"{"on": true}"#), 200);
        assert_eq!(asked(), [None, off, None]);
        assert_eq!(post("C/solo", r#"{"on": true}"#), 200);
        assert_eq!(asked(), [off, None, on], "C instead of A");
        assert_eq!(post("C/solo", r#"{"on": false}"#), 200);
        assert_eq!(asked(), [on, on, off], "as before A");
        // Switching one by itself ends it too.
        assert_eq!(post("A/solo", r#"{"on": true}"#), 200);
        assert_eq!(asked(), [None, off, None]);
        assert_eq!(post("C/bluetooth", r#"{"enabled": true}"#), 200);
        assert_eq!(asked(), [None, on, on]);
        assert!(shared.config().solo.is_empty());
    }

    #[test]
    fn node_bluetooth_is_kept_and_sent_when_the_node_can_take_it() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/bluetooth";
        let post = |body: &str| answer(w.handle(&request("POST", url, &[AUTH], body)));

        assert_eq!(route("POST", url), Route::SetNodeBluetooth("N1".into()));
        assert_eq!(route("GET", url), Route::WrongMethod);
        assert_eq!(
            route("POST", "/api/v1/nodes/a.b/bluetooth"),
            Route::NotFound
        );
        let unauthorised = answer(w.handle(&request("POST", url, &[], r#"{"enabled":false}"#)));
        assert_eq!(unauthorised.status, 401);
        let foreign = answer(w.handle(&request(
            "POST",
            url,
            &[AUTH, ("Origin", "http://evil.example")],
            r#"{"enabled":false}"#,
        )));
        assert_eq!(foreign.status, 403);
        assert_eq!(post("{").status, 400);
        assert_eq!(post(r#"{"enabled": "no"}"#).status, 400);
        assert!(shared.config().node_bluetooth("N1"), "nothing kept");

        // Not connected: kept for later.
        let away = post(r#"{"enabled": false}"#);
        assert_eq!(away.status, 200);
        assert_eq!(
            body(&away),
            json!({"bluetooth": {"enabled": null, "wanted": false, "supported": null},
                   "applies": "conn"})
        );
        assert!(!shared.config().node_bluetooth("N1"));

        // It connects and says it's on: the service turns it off, once.
        let (outputs, sent) = std::sync::mpsc::channel();
        shared.node_attached("N1", outputs);
        shared.model().node_found("N1", Link::Wifi);
        shared.model().node_hello("N1", [0, 9, 2], 1, 5);
        assert_eq!(
            shared.bluetooth_state("N1", true),
            Some(Message::BluetoothSet { enabled: false })
        );
        assert_eq!(shared.bluetooth_state("N1", true), None);
        assert_eq!(shared.bluetooth_state("N1", false), None);

        // Connected: sent at once, over Wi-Fi too.
        let on = post(r#"{"enabled": true}"#);
        assert_eq!(on.status, 200);
        assert_eq!(body(&on)["applies"], "now");
        assert_eq!(
            body(&on)["bluetooth"],
            json!({"enabled": false, "wanted": true, "supported": true})
        );
        assert_eq!(
            sent.try_recv().unwrap(),
            Message::BluetoothSet { enabled: true }
        );
        assert_eq!(shared.bluetooth_state("N1", true), None);
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(
            state["nodes"][0]["bluetooth"],
            json!({"enabled": true, "wanted": true, "supported": true})
        );

        // Older firmware: never sent; turning off is refused.
        shared.model().node_hello("N1", [0, 9, 1], 1, 5);
        let old = post(r#"{"enabled": false}"#);
        assert_eq!(old.status, 409);
        assert!(body(&old)["error"].as_str().unwrap().contains("0.9.2"));
        assert_eq!(post(r#"{"enabled": true}"#).status, 200);
        assert!(sent.try_recv().is_err(), "nothing sent to an old node");
    }

    #[test]
    fn node_update_starts_once_for_a_node_that_can_take_it() {
        use crate::firmware::test_images::{image, uf2};
        use crate::web::model::{Link, UpdatePhase};
        let dir = std::env::temp_dir().join(format!("blueteeth-ota-http-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("blueteeth_m4.uf2");
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/update";
        let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));
        let state = || {
            // As it is now: what the test changes doesn't come by the window.
            shared.state_changed();
            body(&answer(w.handle(&request(
                "GET",
                "/api/v1/state",
                &[AUTH],
                "",
            ))))
        };
        let path = file.to_string_lossy().into_owned();
        let patch = json!({"advanced": {"firmware_file": path}});
        shared.config().patch_settings(&patch).unwrap();

        assert_eq!(route("GET", url), Route::WrongMethod);
        assert_eq!(route("POST", "/api/v1/nodes/a.b/update"), Route::NotFound);
        assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
        let missing = post();
        assert_eq!(missing.status, 409);
        assert!(body(&missing)["error"]
            .as_str()
            .unwrap()
            .starts_with("No node firmware to install"));
        assert_eq!(state()["firmware_available"], Value::Null);
        assert_eq!(state()["features"]["ota"], true);

        std::fs::write(&file, uf2(&image("blueteeth_m4", Some("0.9.1"), 3000))).unwrap();
        assert_eq!(state()["firmware_available"], "0.9.1");
        assert_eq!(post().status, 409, "not connected");
        let (outputs, _sent) = std::sync::mpsc::channel();
        shared.node_attached("N1", outputs);
        shared.model().node_found("N1", Link::Wifi);
        assert_eq!(post().status, 409, "no HELLO yet");
        shared.model().node_hello("N1", [0, 8, 8], 1, 5);
        let old = post();
        assert_eq!(old.status, 409);
        assert!(body(&old)["error"].as_str().unwrap().contains("0.8.8"));
        assert_eq!(state()["nodes"][0]["update"]["state"], "idle");

        shared.model().node_hello("N1", [0, 9, 0], 1, 5);
        let ok = post();
        assert_eq!(ok.status, 202, "over Wi-Fi too");
        assert_eq!(body(&ok), json!({"updating": true, "version": "0.9.1"}));
        let image = shared.take_update_request("N1").unwrap();
        assert_eq!(image.version, [0, 9, 1]);
        assert!(shared.take_update_request("N1").is_none());
        let update = &state()["nodes"][0]["update"];
        assert_eq!(update["state"], "sending");
        assert_eq!(update["percent"], 0);
        assert_eq!(post().status, 409, "already running");

        shared.model().update_failed("N1", "test");
        assert_eq!(post().status, 202, "again after a failure");
        shared
            .model()
            .update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        assert_eq!(post().status, 409, "still restarting");
        shared.node_detached("N1");
        assert!(shared.take_update_request("N1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pairing_bond_sync_forget_and_node_settings_end_to_end() {
        use crate::tunnel::message::{kind as msg, BondRecord, NodeSetting, ScanResult, Transport};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let dir = std::env::temp_dir().join(format!("blueteeth-pair-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.load_bonds(Some(dir.join("bonds.bin")));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let call = |method: &str, url: &str, body: &str| {
            let a = answer(w.handle(&request(method, url, &[AUTH], body)));
            (a.status, body_or_null(&a))
        };
        fn body_or_null(a: &Answer) -> Value {
            serde_json::from_slice(&a.body).unwrap_or(Value::Null)
        }
        let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
        let connect = |serial: &str, firmware: [u8; 3]| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, firmware, 1, 5);
            shared.radio_hello(serial, firmware);
            rx
        };
        const PAD: [u8; 6] = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];
        let mut key_bytes = vec![1, 0];
        key_bytes.extend_from_slice(&PAD);
        key_bytes.push(4);
        key_bytes.extend_from_slice(&[0xA7; 16]);
        let record = BondRecord::new(key_bytes.clone()).unwrap();

        // An old node is skipped; two new ones sync (nothing to sync yet).
        let old = connect("OLD", [0, 9, 5]);
        assert!(drain(&old).is_empty());
        let a = connect("A", [0, 10, 0]);
        let b = connect("B", [0, 10, 0]);
        assert_eq!(drain(&a), vec![Message::BondsGet]);
        assert_eq!(drain(&b), vec![Message::BondsGet]);
        for node in ["A", "B"] {
            assert!(shared
                .radio_message(node, Message::BondsEnd { count: 0 })
                .is_none());
        }

        // Another computer linked in as a node (a cluster's server): never
        // looked on, and not said to need firmware.
        let (pc_tx, pc_rx) = channel();
        shared.node_attached("RC0000000000ABF7", pc_tx);
        shared
            .model()
            .node_found("RC0000000000ABF7", Link::Computer);

        // Scan on all nodes: the old one is skipped.
        let (status, scan) = call("POST", "/api/v1/scan", "");
        assert_eq!(status, 202, "{scan}");
        assert_eq!(scan["nodes"], json!(["A", "B"]));
        assert_eq!(
            scan["skipped"],
            json!([{ "node": "OLD", "why": scan["skipped"][0]["why"] }])
        );
        assert!(pc_rx.try_recv().is_err());
        assert_eq!(drain(&a), vec![Message::ScanStart { seconds: 20 }]);
        assert_eq!(call("POST", "/api/v1/scan", r#"{"nodes": []}"#).0, 400);
        assert_eq!(call("POST", "/api/v1/scan", r#"{"nodes": ["OLD"]}"#).0, 409);
        drain(&b);
        let heard = |rssi: i8| {
            Message::ScanResult(ScanResult {
                transport: Transport::Classic,
                address_type: 0,
                address: PAD,
                rssi,
                class_of_device: 0x00_2508,
                appearance: 0,
                flags: 2,
                name: "Joy-Con (R)".into(),
            })
        };
        shared.radio_message("A", heard(-70));
        shared.radio_message("B", heard(-55));
        let state = w.state_json();
        assert_eq!(state["features"]["pairing"], true);
        let result = &state["pairing"]["scan"]["results"][0];
        assert_eq!(result["best"], "B");
        assert_eq!(result["name"], "Joy-Con (R)");

        // Pair: B hears it best.
        assert_eq!(
            call("POST", "/api/v1/pair", r#"{"address": "nope"}"#).0,
            400
        );
        let (status, pair) = call(
            "POST",
            "/api/v1/pair",
            r#"{"address": "98:b6:e9:01:02:7c"}"#,
        );
        assert_eq!((status, &pair["node"]), (202, &json!("B")));
        assert_eq!(
            drain(&b),
            vec![Message::Pair {
                transport: Transport::Classic,
                address_type: 0,
                address: PAD
            }]
        );
        assert_eq!(
            drain(&a),
            vec![Message::ScanStop],
            "the other node stops looking"
        );
        shared.radio_message(
            "B",
            Message::PairPrompt {
                address: PAD,
                kind: 2,
                passkey: 42,
            },
        );
        assert_eq!(w.state_json()["pairing"]["pair"]["prompt"]["passkey"], 42);
        assert_eq!(
            call("POST", "/api/v1/pair/input", r#"{"answer": "accept"}"#).0,
            202
        );
        assert_eq!(
            drain(&b),
            vec![Message::PairInput {
                address: PAD,
                kind: 1,
                passkey: 0
            }]
        );
        shared.radio_message(
            "B",
            Message::PairResult {
                address: PAD,
                status: 0,
            },
        );
        shared.radio_message("B", Message::BondRecord(record.clone()));
        assert_eq!(
            drain(&a),
            vec![Message::BondPush(record.clone())],
            "copied to A"
        );
        shared.radio_message(
            "A",
            Message::BondPushed {
                address: PAD,
                status: 0,
            },
        );
        let state = w.state_json();
        assert_eq!(state["pairing"]["pair"]["result"], "paired");
        assert_eq!(state["pairing"]["pair"]["copied_to"], 1);
        let device = &state["devices"][0];
        assert_eq!(device["address"], "98:B6:E9:01:02:7C");
        assert_eq!(device["name"], "Joy-Con (R)", "known from its bond");
        assert_eq!(device["paired"], json!({"on": 2, "of": 2}));
        // No key material anywhere the window sees, nor in the log.
        let text = state.to_string();
        assert!(
            !text.contains("a7a7") && !text.contains("A7A7") && !text.contains("167,167"),
            "{text}"
        );
        assert!(shared
            .logs
            .after(0)
            .iter()
            .all(|l| !l.text.contains("a7a7")));
        assert_eq!(call("DELETE", "/api/v1/pair", "").0, 200);
        assert_eq!(w.state_json()["pairing"]["pair"], Value::Null);

        // The master copy is on disk, and a restart reads it back.
        let reread = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        reread.load_bonds(Some(dir.join("bonds.bin")));
        assert_eq!(reread.bonds().entry(&PAD).unwrap().record, record);

        // Forget: A is told now; B is offline and told when it's back, and
        // its listing doesn't bring the bond back.
        shared.node_detached("B");
        let (status, forgot) = call("POST", "/api/v1/devices/98:B6:E9:01:02:7C/forget", "");
        assert_eq!(status, 200);
        assert_eq!(
            forgot,
            json!({"forgotten": true, "nodes_now": 1, "nodes_later": 1})
        );
        assert_eq!(drain(&a), vec![Message::BondDelete { address: PAD }]);
        assert_eq!(w.state_json()["devices"], json!([]), "hidden");
        let b = connect("B", [0, 10, 0]);
        assert_eq!(
            drain(&b),
            vec![Message::BondDelete { address: PAD }, Message::BondsGet]
        );
        shared.radio_message("B", Message::BondRecord(record));
        assert_eq!(drain(&b), vec![Message::BondDelete { address: PAD }]);
        shared.radio_message("B", Message::BondsEnd { count: 1 });
        shared.radio_message(
            "A",
            Message::BondDeleted {
                address: PAD,
                status: 0,
            },
        );
        shared.radio_message(
            "B",
            Message::BondDeleted {
                address: PAD,
                status: 0,
            },
        );
        assert!(!shared.bonds().forgetting(&PAD));
        assert!(shared.bonds().entry(&PAD).is_none());

        // Node settings: only once the node has listed them.
        let url = "/api/v1/nodes/A/settings";
        let (status, refusal) = call("POST", url, r#"{"max_devices": 3}"#);
        assert_eq!(status, 409);
        assert_eq!(refusal["error"], crate::web::pairing::NEEDS_FIRMWARE);
        // A refused change saves none of its parts.
        let (status, _) = call(
            "POST",
            url,
            r#"{"max_devices": 3, "name": "Hall", "signal_offset_db": 5}"#,
        );
        assert_eq!(status, 409);
        assert_eq!(shared.config().node_name("A"), None);
        assert!(!shared.config().nodes.contains_key("A"));
        // A node this service has never seen: nothing is made for it.
        let (status, _) = call(
            "POST",
            "/api/v1/nodes/NEVERSEEN1/settings",
            r#"{"name": "Attic", "signal_offset_db": 3}"#,
        );
        assert_eq!(status, 404);
        assert!(!shared.config().nodes.contains_key("NEVERSEEN1"));
        shared.radio_message(
            "A",
            Message::NodeSettings(vec![
                NodeSetting::byte(setting::MAX_DEVICES, 4),
                NodeSetting::byte(setting::STATUS_LIGHT, 1),
            ]),
        );
        let node = w.state_json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["serial"] == "A")
            .cloned()
            .unwrap();
        assert_eq!(node["settings"]["max_devices"], 4);
        assert_eq!(node["max_devices"], 4);
        assert_eq!(node["settings"]["tx_power_dbm"], Value::Null);
        assert_eq!(call("POST", url, r#"{"max_devices": 9}"#).0, 400);
        assert_eq!(
            call("POST", url, r#"{"tx_power_dbm": 4}"#).0,
            409,
            "not listed"
        );
        assert_eq!(call("POST", url, r#"{"colour": 4}"#).0, 400);
        assert_eq!(call("POST", url, "{}").0, 400);
        // A fitted light: refused if the board uses the pin, else to the node
        // only if it lists the key.
        let (status, why) = call(
            "POST",
            url,
            r#"{"light_fitted": {"kind": "pin", "pins": [25]}}"#,
        );
        assert_eq!(status, 400);
        assert!(why.to_string().contains("board"), "{why}");
        assert_eq!(call("POST", url, r#"{"light_level": 101}"#).0, 400);
        for seconds in ["4", "3601", "-1", "\"x\""] {
            let body = format!("{{\"rest_after_s\": {seconds}}}");
            assert_eq!(call("POST", url, &body).0, 400, "{seconds}");
        }
        assert_eq!(
            call(
                "POST",
                url,
                r#"{"light_fitted": {"kind": "ws2812", "pins": [16]}}"#
            )
            .0,
            409,
            "not listed"
        );
        let (status, changed) = call(
            "POST",
            url,
            r#"{"max_devices": 3, "status_light": false, "name": "Kitchen", "signal_offset_db": -4}"#,
        );
        assert_eq!((status, &changed["applies"]), (200, &json!("now")));
        assert_eq!(
            drain(&a),
            vec![Message::NodeSettings(vec![
                NodeSetting::byte(setting::MAX_DEVICES, 3),
                NodeSetting::byte(setting::STATUS_LIGHT, 0),
            ])]
        );
        assert_eq!(shared.config().node_name("A").as_deref(), Some("Kitchen"));
        assert_eq!(shared.config().nodes["A"].signal_offset_db, -4);
        assert_eq!(call("POST", url, r#"{"name": null}"#).0, 200);
        assert_eq!(shared.config().node_name("A"), None);
        assert_eq!(call("POST", "/api/v1/nodes/A/identify", "").0, 202);
        assert_eq!(
            drain(&a),
            vec![Message::NodeSettings(vec![NodeSetting::byte(
                setting::IDENTIFY,
                10
            )])]
        );
        assert_eq!(call("POST", "/api/v1/nodes/A/restart", "").0, 202);
        assert_eq!(drain(&a)[0].encode().unwrap(), vec![0x81, 0]);
        assert_eq!(call("POST", "/api/v1/nodes/OLD/restart", "").0, 409);
        shared.radio_refused("A", msg::NODE_SETTINGS);
        assert_eq!(call("POST", "/api/v1/nodes/A/identify", "").0, 409);
        let unauthorised = answer(w.handle(&request("POST", "/api/v1/scan", &[], "")));
        assert_eq!(unauthorised.status, 401);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn room_names_and_status_pages_reach_the_nodes() {
        use crate::tunnel::message::{kind as msg, setting, NodeSetting};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let mut config = Config::default();
        config.set_node_name("NEW", Some("Living room"));
        let shared = Arc::new(Shared::new(config, None, Arc::new(LogRing::default())));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let call =
            |url: &str, body: &str| answer(w.handle(&request("POST", url, &[AUTH], body))).status;
        let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
        let connect = |serial: &str, firmware: [u8; 3]| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, firmware, 1, 5);
            shared.radio_hello(serial, firmware);
            rx
        };
        let page = |on: u8, name: &str| {
            Message::NodeSettings(vec![
                NodeSetting::byte(setting::MAX_DEVICES, 8),
                NodeSetting::byte(setting::STATUS_PAGE, on),
                NodeSetting::room_name(name),
            ])
        };
        let settings_of = |serial: &str| {
            w.state_json()["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["serial"] == serial)
                .unwrap()["settings"]
                .clone()
        };

        // A 0.11.15 node connects with no name: it gets its room once it
        // lists its settings (after SYNC), and not again once it has it.
        let new = connect("NEW", [0, 11, 15]);
        drain(&new);
        assert!(shared.radio_message("NEW", page(1, "")).is_none());
        assert_eq!(
            drain(&new),
            vec![Message::NodeSettings(vec![NodeSetting::room_name(
                "Living room"
            )])]
        );
        assert!(shared
            .radio_message("NEW", page(1, "Living room"))
            .is_none());
        assert!(drain(&new).is_empty());
        assert_eq!(settings_of("NEW")["status_page"], true);

        // Renamed: the new name goes now, cut to 32 bytes.
        let long = "Upstairs landing by the big window";
        assert_eq!(
            call(
                "/api/v1/nodes/NEW/settings",
                &format!(r#"{{"name": "{long}"}}"#)
            ),
            200
        );
        let sent = drain(&new);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].encode().unwrap()[2..],
            long.as_bytes()[..32].trim_ascii_end().to_vec()[..]
        );
        // Back to no name: the node is sent an empty one.
        shared.radio_message("NEW", page(1, &long[..32]));
        drain(&new);
        assert_eq!(call("/api/v1/nodes/NEW/settings", r#"{"name": null}"#), 200);
        assert_eq!(
            drain(&new),
            vec![Message::NodeSettings(vec![NodeSetting::room_name("")])]
        );

        // The status page switch applies now.
        assert_eq!(
            call("/api/v1/nodes/NEW/settings", r#"{"status_page": false}"#),
            200
        );
        assert_eq!(
            drain(&new),
            vec![Message::NodeSettings(vec![NodeSetting::byte(
                setting::STATUS_PAGE,
                0
            )])]
        );
        shared.radio_message("NEW", page(0, ""));
        assert_eq!(settings_of("NEW")["status_page"], false);

        // A node before 0.11.15 lists neither key: renaming it sends
        // nothing and fails nothing; the switch is refused, not sent.
        let old = connect("OLD", [0, 11, 14]);
        shared.radio_message(
            "OLD",
            Message::NodeSettings(vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]),
        );
        drain(&old);
        assert_eq!(
            call("/api/v1/nodes/OLD/settings", r#"{"name": "Garage"}"#),
            200
        );
        assert_eq!(shared.config().node_name("OLD").as_deref(), Some("Garage"));
        assert!(drain(&old).is_empty());
        assert_eq!(
            call("/api/v1/nodes/OLD/settings", r#"{"status_page": true}"#),
            409
        );
        assert!(drain(&old).is_empty());
        assert_eq!(settings_of("OLD")["status_page"], Value::Null);
        // One that refuses NODE_SETTINGS altogether isn't sent its name.
        shared.radio_refused("OLD", msg::NODE_SETTINGS);
        assert_eq!(
            call("/api/v1/nodes/OLD/settings", r#"{"name": "Shed"}"#),
            200
        );
        assert!(drain(&old).is_empty());
    }

    #[test]
    fn moving_by_kind_and_quiet_lights_reach_only_nodes_that_take_them() {
        use crate::tunnel::message::{setting, HandoffOverride, NodeSetting};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let call = |method: &str, url: &str, body: &str| {
            answer(w.handle(&request(method, url, &[AUTH], body))).status
        };
        let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
        let connect = |serial: &str, firmware: [u8; 3]| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, firmware, 1, 5);
            shared.radio_hello(serial, firmware);
            rx
        };
        // Everything at the service's values, so only the overrides go.
        let listed = |kinds: bool| {
            let mut list = vec![
                NodeSetting::byte(setting::MAX_DEVICES, 8),
                NodeSetting::byte(setting::STATUS_LIGHT, 1),
            ];
            list.extend(crate::web::rooms::wanted_settings(
                &shared.config().settings.roaming,
            ));
            if !kinds {
                list.retain(|s| s.key != setting::HANDOFF_KINDS);
            }
            Message::NodeSettings(list)
        };
        let pad = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];

        let new = connect("NEW", [0, 11, 18]);
        let old = connect("OLD", [0, 11, 17]);
        assert!(shared.radio_message("NEW", listed(true)).is_none());
        assert!(shared.radio_message("OLD", listed(false)).is_none());
        assert_eq!(
            drain(&new).last(),
            Some(&Message::HandoffOverrides(Vec::new())),
            "a 0.11.18 node gets the (empty) list once"
        );
        assert!(
            !drain(&old)
                .iter()
                .any(|m| matches!(m, Message::HandoffOverrides(_))),
            "an older node never does"
        );

        // A device's own choice goes to the nodes that take it, at once.
        let url = "/api/v1/devices/3C:FA:06:00:00:C2";
        assert_eq!(call("PATCH", url, r#"{"handoff": "sometimes"}"#), 400);
        assert_eq!(call("PATCH", url, r#"{"handoff": "never"}"#), 200);
        assert_eq!(
            drain(&new),
            vec![Message::HandoffOverrides(vec![HandoffOverride {
                address: pad,
                choice: 2
            }])]
        );
        assert!(drain(&old).is_empty());
        assert_eq!(call("PATCH", url, r#"{"name": "Desk pad"}"#), 200);
        assert!(drain(&new).is_empty(), "nothing else sends it again");

        // The device's page: whether it moves, and the older nodes.
        let mut roaming = shared.config().settings.roaming.clone();
        roaming.handoff = true;
        shared.config().settings.roaming = roaming;
        let mut fake = json!({"devices": [
            {"address": "3C:FA:06:00:00:C2", "kind": "controller", "settings": {"handoff": "never"}},
            {"address": "28:CD:C1:00:00:A1", "kind": "keyboard", "settings": {"handoff": "default"}},
            {"address": "28:CD:C1:00:00:A2", "kind": "unknown", "settings": {"handoff": "always"}},
        ]});
        shared.decorate_rooms(&mut fake, &shared.config());
        let moving = |i: usize| fake["devices"][i]["moving"].clone();
        assert_eq!(moving(0)["moves"], false, "its own choice is Never");
        assert_eq!(moving(1)["moves"], true, "keyboards move by default");
        assert_eq!(
            moving(2)["moves"],
            false,
            "a kind not known yet never moves"
        );
        assert_eq!(moving(0)["older_nodes"], json!(["Node OLD"]));

        // The status light: Quiet only for nodes that have it.
        assert_eq!(
            call(
                "POST",
                "/api/v1/nodes/OLD/settings",
                r#"{"status_light": "quiet"}"#
            ),
            409
        );
        assert!(drain(&old).is_empty());
        assert_eq!(
            call(
                "POST",
                "/api/v1/nodes/NEW/settings",
                r#"{"status_light": "dim"}"#
            ),
            400
        );
        assert_eq!(
            call(
                "POST",
                "/api/v1/nodes/NEW/settings",
                r#"{"status_light": "quiet"}"#
            ),
            200
        );
        assert_eq!(
            drain(&new),
            vec![Message::NodeSettings(vec![NodeSetting::byte(
                setting::STATUS_LIGHT,
                2
            )])]
        );
        assert_eq!(
            call(
                "POST",
                "/api/v1/nodes/OLD/settings",
                r#"{"status_light": "off"}"#
            ),
            200
        );
        let nodes = w.state_json()["nodes"].clone();
        let node = |serial: &str| {
            nodes
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["serial"] == serial)
                .unwrap()["settings"]
                .clone()
        };
        assert_eq!(node("NEW")["quiet_light"], true);
        assert_eq!(node("OLD")["quiet_light"], false);
        assert_eq!(node("OLD")["status_light"], "on");
    }

    #[test]
    fn weak_devices_are_handed_off_only_while_another_node_could_take_them() {
        use crate::tunnel::message::{setting, NodeSetting};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let mut config = Config::default();
        config.settings.roaming.handoff = true;
        let shared = Arc::new(Shared::new(config, None, Arc::new(LogRing::default())));
        let connect = |serial: &str| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, [0, 11, 18], 1, 8);
            shared.radio_hello(serial, [0, 11, 18]);
            rx
        };
        // The hand-off level last sent, if any was.
        let sent = |rx: &Receiver<Message>| -> Option<NodeSetting> {
            rx.try_iter()
                .filter_map(|m| match m {
                    Message::NodeSettings(list) => {
                        list.into_iter().find(|s| s.key == setting::HANDOFF_BELOW)
                    }
                    _ => None,
                })
                .last()
        };
        let level = |value| NodeSetting::byte(setting::HANDOFF_BELOW, value);
        let says = |serial: &str, value| {
            assert!(shared
                .radio_message(serial, Message::NodeSettings(vec![level(value)]))
                .is_none());
        };

        let a = connect("A");
        says("A", 0xB0);
        assert_eq!(sent(&a), Some(level(0)), "the only node keeps weak devices");
        says("A", 0);
        assert_eq!(sent(&a), None);

        let _b = connect("B");
        assert_eq!(sent(&a), Some(level(0xB0)), "B could take them");
        says("A", 0xB0);

        let _ = shared.bluetooth_state("B", false);
        assert_eq!(sent(&a), Some(level(0)), "not with its Bluetooth off");
        says("A", 0);
        let _ = shared.bluetooth_state("B", true);
        assert_eq!(sent(&a), Some(level(0xB0)));
        says("A", 0xB0);

        shared.radio_gone("B");
        assert_eq!(sent(&a), Some(level(0)), "nor once it's gone");
    }

    #[test]
    fn a_switch2_controller_never_paired_here_is_not_taken() {
        use crate::web::model::Link;
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let (tx, rx) = std::sync::mpsc::channel();
        shared.node_attached("A", tx);
        shared.model().node_found("A", Link::Usb);
        shared.model().node_hello("A", [0, 11, 37], 1, 8);
        shared.radio_hello("A", [0, 11, 37]);
        const PAD: [u8; 6] = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
        let text = "3C:FA:06:00:00:C2";
        let seen = |kind| Message::AdvSeen {
            address_type: 0,
            address: PAD,
            rssi: -50,
            kind,
            flags: 0,
        };
        let heard = || {
            let readings = shared
                .model()
                .signal
                .json(text, Instant::now(), SystemTime::now());
            readings.to_string().contains("-50")
        };
        assert!(!shared.switch2_known(&PAD));
        shared.radio_message("A", seen(2));
        assert!(!heard(), "its advert isn't even counted");
        // Once paired (so named), it's taken.
        shared.model().remember_name(text, "Joy-Con 2 (R)");
        assert!(shared.switch2_known(&PAD));
        shared.radio_message("A", seen(2));
        assert!(heard());
        // Forgotten: kept out, though its settings are kept, until it's paired.
        shared.forget_device(PAD, false);
        assert!(shared.config().forgotten.contains_key(text));
        assert!(!shared.switch2_known(&PAD), "forgotten");
        shared.config().restore_device(text);
        assert!(shared.switch2_known(&PAD), "paired again");
        drop(rx);
        // With no other node, it can't move anywhere.
        let mut state = json!({"devices": [{"address": text, "node": "A"}]});
        shared.decorate_rooms(&mut state, &shared.config());
        assert_eq!(state["devices"][0]["moving"]["nowhere"], true);
    }

    #[test]
    fn rooms_are_chosen_and_their_settings_pushed() {
        use crate::tunnel::message::{setting, NodeSetting};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
        let connect = |serial: &str, firmware: [u8; 3]| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, firmware, 1, 8);
            shared.radio_hello(serial, firmware);
            rx
        };
        const PAD: [u8; 6] = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
        let seen = |rssi| Message::AdvSeen {
            address_type: 0,
            address: PAD,
            rssi,
            kind: 1,
            flags: 1,
        };

        // Mode 1 for 0.11 nodes only, at HELLO.
        let a = connect("A", [0, 11, 0]);
        let b = connect("B", [0, 11, 0]);
        let old = connect("C", [0, 10, 1]);
        assert!(drain(&a).contains(&Message::Arbitration { mode: 1 }));
        assert!(drain(&b).contains(&Message::Arbitration { mode: 1 }));
        assert!(!drain(&old)
            .iter()
            .any(|m| matches!(m, Message::Arbitration { .. })));

        // The room keys a node lists are brought in line, once.
        let listed = vec![
            NodeSetting::byte(setting::MAX_DEVICES, 8),
            NodeSetting::byte(setting::WEAK_LINK_BELOW, 0),
            NodeSetting::byte(setting::REFUSE_FOR, 10),
            NodeSetting::byte(setting::HANDOFF_BELOW, 0),
            NodeSetting::byte(setting::HANDOFF_AFTER, 3),
            NodeSetting::byte(setting::HANDOFF_COOLDOWN, 30),
        ];
        shared.radio_message("A", Message::NodeSettings(listed.clone()));
        assert_eq!(
            drain(&a),
            vec![Message::NodeSettings(vec![NodeSetting::byte(
                setting::WEAK_LINK_BELOW,
                0xAB
            )])],
            "-85 dBm"
        );
        shared.radio_message("A", Message::NodeSettings(listed.clone()));
        assert!(drain(&a).is_empty(), "not sent again in a loop");
        shared.radio_message("C", Message::NodeSettings(listed));

        // A change goes to every 0.11 node at once; turning choosing off
        // sends mode 0.
        let patched = answer(w.handle(&request(
            "PATCH",
            "/api/v1/settings",
            &[AUTH],
            r#"{"roaming":{"handoff":true,"by_signal":false}}"#,
        )));
        assert_eq!(patched.status, 200);
        let sent = drain(&a);
        assert!(sent.contains(&Message::Arbitration { mode: 0 }), "{sent:?}");
        assert!(sent.iter().any(|m| matches!(m, Message::NodeSettings(list)
            if list.contains(&NodeSetting::byte(setting::HANDOFF_BELOW, 0xB0)))));
        assert!(drain(&b).contains(&Message::Arbitration { mode: 0 }));
        assert!(drain(&old).is_empty(), "older nodes get nothing new");
        answer(w.handle(&request(
            "PATCH",
            "/api/v1/settings",
            &[AUTH],
            r#"{"roaming":{"by_signal":true}}"#,
        )));
        drain(&a);
        drain(&b);

        // Both hear the pad; B by more than the margin: B connects it.
        // It is decided as soon as both have reported, not at the end of the
        // window.
        assert!(shared.radio_message("B", seen(-60)).is_none());
        shared.radio_message("B", seen(-56));
        let now = Instant::now();
        shared.rooms_tick(now);
        assert!(drain(&b).is_empty(), "A hasn't reported yet");
        shared.radio_message("A", seen(-71));
        shared.rooms_tick(now);
        let connect_msg = Message::Connect {
            address_type: 0,
            address: PAD,
        };
        assert_eq!(drain(&b), vec![connect_msg.clone()]);
        assert!(drain(&a).is_empty());
        // B can't: A, still hearing it, is tried at once.
        shared.radio_message("A", seen(-70));
        shared.radio_message(
            "B",
            Message::ConnectFailed {
                address_type: 0,
                address: PAD,
                status: 2,
            },
        );
        assert_eq!(drain(&a), vec![connect_msg]);

        // The device's detail shows the choice and what happened.
        let mut fake = serde_json::json!({"devices": [{"address": "3C:FA:06:00:00:C2"}]});
        shared.decorate_rooms(&mut fake, &shared.config());
        let d = &fake["devices"][0];
        assert_eq!(d["room"]["node"], "A");
        assert_eq!(
            d["room"]["readings"][1]["dbm"], -58,
            "B: mean of -60 and -56"
        );
        assert_eq!(d["room_events"][0]["kind"], "connect_failed");
        // Its advertising went into the Signal page's history.
        assert!(shared
            .model()
            .signal
            .latest("3C:FA:06:00:00:C2", "A", Instant::now())
            .is_some());
    }

    #[test]
    fn the_shared_identity_is_copied_and_never_shown() {
        use crate::tunnel::message::{NodeIdentity, SharedIdentity};
        use crate::web::model::Link;
        use std::sync::mpsc::{channel, Receiver};

        let dir =
            std::env::temp_dir().join(format!("blueteeth-identity-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.load_identity(Some(dir.join("identity.bin")));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let call = |method: &str, url: &str| {
            let a = answer(w.handle(&request(method, url, &[AUTH], "")));
            (
                a.status,
                serde_json::from_slice::<Value>(&a.body).unwrap_or(Value::Null),
            )
        };
        let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
        let connect = |serial: &str| {
            let (tx, rx) = channel();
            shared.node_attached(serial, tx);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, [0, 10, 1], 1, 8);
            rx
        };
        let node = |serial: &str| {
            w.state_json()["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["serial"] == serial)
                .cloned()
                .unwrap()
        };
        const A1: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
        const A9: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA9];
        const C1: [u8; 6] = [0x28, 0xCD, 0xC1, 0x1A, 0x00, 0xC1];
        let mut bytes = [0xA7; 38];
        bytes[..6].copy_from_slice(&A1);
        let identity = SharedIdentity::from_bytes(bytes);
        let report = |active, factory, flags, bonds| {
            Message::Identity(NodeIdentity {
                active,
                factory,
                flags,
                bonds,
            })
        };

        // A (factory address, bonds) and B (A's imported): A1 is taken.
        let a = connect("A");
        let b = connect("B");
        assert_eq!(node("A")["identity"], Value::Null, "nothing reported yet");
        assert!(shared.radio_message("A", report(A1, A1, 2, 4)).is_none());
        assert_eq!(drain(&a), vec![Message::IdentityGet]);
        shared.radio_message("B", report(A1, A9, 3, 4));
        assert!(drain(&b).is_empty());
        shared.radio_message("A", Message::IdentityRecord(Some(identity.clone())));
        let state = w.state_json();
        assert_eq!(state["shared_identity"], "28:CD:C1:00:00:A1");
        assert_eq!(state["features"]["identity"], true);
        assert_eq!(node("B")["identity"]["shared"], true);
        assert!(dir.join("identity.bin").exists());

        // A new node with no pairings gets it by itself.
        let n = connect("N");
        shared.radio_message("N", report(C1, C1, 2, 0));
        assert_eq!(drain(&n), vec![Message::IdentityPush(identity.clone())]);
        shared.radio_message("N", Message::IdentityPushed { status: 0 });
        shared.radio_message("N", report(A1, C1, 3, 0));
        assert_eq!(node("N")["identity"]["shared"], true);

        // One with pairings of its own waits for the owner.
        let p = connect("P");
        shared.radio_message("P", report(C1, C1, 2, 3));
        assert!(drain(&p).is_empty());
        let shown = node("P")["identity"].clone();
        assert_eq!(shown["shared"], false);
        assert_eq!(shown["own_bonds"], 3);
        assert_eq!(shown["address"], "28:CD:C1:1A:00:C1");
        let unauthorised = answer(w.handle(&request("POST", "/api/v1/nodes/P/identity", &[], "")));
        assert_eq!(unauthorised.status, 401);
        assert_eq!(
            call("POST", "/api/v1/nodes/X/identity").0,
            409,
            "not connected"
        );
        assert_eq!(
            call("POST", "/api/v1/nodes/B/identity").0,
            409,
            "already shared"
        );
        assert_eq!(call("POST", "/api/v1/nodes/P/identity").0, 202);
        assert_eq!(drain(&p), vec![Message::IdentityPush(identity.clone())]);
        shared.radio_message("P", Message::IdentityPushed { status: 3 });
        assert_eq!(node("P")["identity"]["push"]["status"], "busy");
        shared.radio_message(
            "P",
            Message::PairResult {
                address: [1, 2, 3, 4, 5, 6],
                status: 0,
            },
        );
        assert_eq!(drain(&p), vec![Message::IdentityPush(identity)]);

        // A restart reads it back; no key byte in the state or the log.
        let again = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        again.load_identity(Some(dir.join("identity.bin")));
        assert_eq!(again.identity().shared_address(), Some(A1));
        let text = w.state_json().to_string();
        assert!(
            !text.contains("a7a7") && !text.contains("A7A7") && !text.contains("167,167"),
            "{text}"
        );
        assert!(shared
            .logs
            .after(0)
            .iter()
            .all(|l| !l.text.to_ascii_lowercase().contains("a7a7") && !l.text.contains("167,167")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_and_diagnostics_are_passed_on_and_nothing_else_new() {
        let w = window();
        w.shared.logs.push("info", "hello".into());
        let (status, said) = w.forwarded("GET", "/api/v1/log?after=0", Vec::new());
        assert_eq!(status, 200);
        assert!(String::from_utf8_lossy(&said).contains("hello"));
        assert_eq!(w.forwarded("GET", "/api/v1/logs", Vec::new()).0, 200);
        let (status, said) = w.forwarded("POST", "/api/v1/diagnostics", Vec::new());
        assert_eq!(status, 200);
        assert!(String::from_utf8_lossy(&said).contains("== Log"));
        // A capture is started and read the same way.
        let ten = br#"{"seconds":600}"#.to_vec();
        assert_eq!(w.forwarded("POST", "/api/v1/capture", ten).0, 200);
        w.shared.logs.push("info", "during it".into());
        w.shared
            .capture_step("N1", 0, 0, 1, &[4, 10, 5, 4, 3, 2, 1, 2, 8, 0x25, 0, 1]);
        let (status, said) = w.forwarded("GET", "/api/v1/capture?after=0&log=0", Vec::new());
        assert_eq!(status, 200);
        let said: Value = serde_json::from_slice(&said).unwrap();
        assert_eq!(said["running"], true);
        assert_eq!(said["attempts"][0]["address"], "02:01:02:03:04:05");
        assert!(said["log"].to_string().contains("during it"));
        assert_eq!(w.forwarded("GET", "/api/v1/settings", Vec::new()).0, 403);
        // Another server's: asked, not answered from here.
        let get = |url: &str| answer(w.handle(&request("GET", url, &[AUTH], "")));
        let other = get("/api/v1/log?after=0&server=RCE221F333038B00");
        assert_eq!(other.status, 502, "not connected");
        assert_eq!(get("/api/v1/log?server=../x").status, 404);
        let own = format!("/api/v1/log?server={}", w.shared.computers().own_id());
        assert_eq!(get(&own).status, 200);
        assert_eq!(get("/api/v1/logs/..%2Fsecrets").status, 404);
    }

    #[test]
    fn flashing_a_board_needs_the_token_and_a_board() {
        let w = window();
        let url = "/api/v1/boards/E/flash";
        assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
        let cross = request("POST", url, &[AUTH, ("Origin", "http://x.example")], "");
        assert_eq!(answer(w.handle(&cross)).status, 403);
        let none = answer(w.handle(&request("POST", url, &[AUTH], "")));
        assert_eq!(none.status, 409);
        assert!(body(&none)["error"].as_str().unwrap().contains("drive E:"));
        let state = body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))));
        assert_eq!(state["features"]["flashing"], true);
        assert_eq!(state["boot_boards"], json!([]));
    }

    #[test]
    fn other_answers() {
        let w = window();
        let no_nodes = answer(w.handle(&request("POST", "/api/v1/scan", &[AUTH], "")));
        assert_eq!(no_nodes.status, 409);
        assert!(body(&no_nodes)["error"]
            .as_str()
            .unwrap()
            .starts_with("No node is connected"));
        let mut big = request("PATCH", "/api/v1/settings", &[AUTH], "");
        big.body_too_large = true;
        assert_eq!(answer(w.handle(&big)).status, 413);
        assert_eq!(
            w.handle(&request("GET", "/api/v1/events", &[AUTH], "")),
            Reply::Events
        );
        assert_eq!(
            answer(w.handle(&request("GET", "/nope", &[], ""))).status,
            404
        );
    }

    #[test]
    fn signal_history_needs_the_token_and_a_device() {
        let w = window();
        let url = "/api/v1/signal?device=aa:bb:cc:dd:ee:01";
        assert_eq!(answer(w.handle(&request("GET", url, &[], ""))).status, 401);
        let missing = answer(w.handle(&request("GET", "/api/v1/signal", &[AUTH], "")));
        assert_eq!(missing.status, 400);
        let empty = answer(w.handle(&request("GET", url, &[AUTH], "")));
        let empty = body(&empty);
        assert_eq!(empty["nodes"], json!([]));
        assert_eq!(empty["window_s"], 600);
        w.shared
            .model()
            .signal
            .record("AA:BB:CC:DD:EE:01", "N1", Some(-61), Instant::now());
        let got = body(&answer(w.handle(&request("GET", url, &[AUTH], ""))));
        assert_eq!(got["nodes"][0]["node"], "N1");
        assert_eq!(got["nodes"][0]["points"][0][1], -61);
        // Another server may ask for it too.
        let (status, passed_on) = w.forwarded("GET", url, Vec::new());
        assert_eq!(status, 200);
        let passed_on: Value = serde_json::from_slice(&passed_on).unwrap();
        assert_eq!(passed_on["nodes"][0]["points"][0][1], -61);
    }

    #[test]
    fn event_frames() {
        assert_eq!(
            sse_frame("state", "{\"a\":1}"),
            "event: state\ndata: {\"a\":1}\n\n"
        );
        assert_eq!(sse_frame("log", "a\nb"), "event: log\ndata: a\ndata: b\n\n");
        let head = sse_head();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains("Content-Type: text/event-stream\r\n"));
        assert!(head.contains("Cache-Control: no-store\r\n"));
        assert!(head.ends_with("\r\n\r\n"));
    }

    /// The real server on a spare port, over a socket.
    #[test]
    fn the_server_answers_over_http() {
        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        let logs = Arc::new(LogRing::default());
        let shared = Arc::new(Shared::new(Config::default(), None, logs.clone()));
        start(shared, Tokens::with(TOKEN.into()), port).unwrap();

        let get = |path: &str, extra: &str| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n"
            )
            .unwrap();
            stream
        };
        let mut text = String::new();
        get("/", "").read_to_string(&mut text).unwrap();
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        assert!(text.contains("Content-Security-Policy: default-src 'self'"));
        assert!(text.contains("<!doctype html>"));

        let stream = get("/api/v1/events", &format!("{TOKEN_HEADER}: {TOKEN}\r\n"));
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = io::BufReader::new(stream);
        let mut seen = String::new();
        let mut line = String::new();
        while !seen.contains("event: state") {
            line.clear();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "stream ended: {seen}"
            );
            seen.push_str(&line);
        }
        assert!(seen.contains("text/event-stream"));
        logs.push("info", "hello from the test".into());
        while !seen.contains("hello from the test") {
            line.clear();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "stream ended: {seen}"
            );
            seen.push_str(&line);
        }
        assert!(seen.contains("event: log"));
        drop(reader);

        // No token: refused at once, without waiting for the body.
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "PATCH /api/v1/settings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Content-Length: 60000\r\n\r\n{{"
        )
        .unwrap();
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"HTTP/1.1 401");
        drop(stream);

        // A body too big to skip doesn't take the service down.
        let mut huge = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            huge,
            "POST /api/v1/scan HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Content-Length: 99999999999999\r\n\r\nxx"
        )
        .unwrap();
        let mut text = String::new();
        get("/", "").read_to_string(&mut text).unwrap();
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        drop(huge);

        // Event streams are limited. The first stream's place is given
        // back once a write to it fails (a state frame each second), so
        // keep trying until all are taken.
        let auth = format!("{TOKEN_HEADER}: {TOKEN}\r\n");
        let mut open: Vec<TcpStream> = Vec::new();
        for _ in 0..100 {
            if open.len() == MAX_STREAMS {
                break;
            }
            let stream = get("/api/v1/events", &auth);
            let mut first = [0u8; 12];
            if (&stream).read_exact(&mut first).is_ok() && &first == b"HTTP/1.1 200" {
                open.push(stream);
            } else {
                thread::sleep(Duration::from_millis(100));
            }
        }
        assert_eq!(open.len(), MAX_STREAMS);
        let mut text = String::new();
        get("/api/v1/events", &auth)
            .read_to_string(&mut text)
            .unwrap();
        assert!(text.starts_with("HTTP/1.1 503"), "{text}");
        drop(open);
    }

    /// The local server with short limits, on a spare port.
    fn limited_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let logs = Arc::new(LogRing::default());
        let shared = Arc::new(Shared::new(Config::default(), None, logs));
        let window = Arc::new(Window::new(shared, TOKEN.into(), port));
        let limits = Limits {
            head: Duration::from_millis(1200),
            body: Duration::from_millis(1200),
            idle: Duration::from_millis(1200),
        };
        serve_local(window, listener, limits).unwrap();
        port
    }

    /// Reads until the server closes (or 10 s pass); what it sent.
    fn until_closed(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn a_trickled_request_is_closed_at_its_deadline() {
        let port = limited_server();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let started = Instant::now();
        // A byte every 200 ms: the head is never finished.
        let head = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Slow: ");
        let mut closed = false;
        for byte in head.bytes().chain(std::iter::repeat(b'a')).take(100) {
            if stream.write_all(&[byte]).is_err() {
                closed = true;
                break;
            }
            thread::sleep(Duration::from_millis(200));
            if started.elapsed() > Duration::from_secs(4) {
                break;
            }
        }
        // Closed without an answer, soon after the 1.2 s deadline.
        let rest = until_closed(&mut stream);
        assert!(closed || rest.is_empty(), "{rest}");
        assert!(started.elapsed() < Duration::from_secs(8));

        // A connection that never sends anything closes too.
        let mut quiet = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let started = Instant::now();
        assert_eq!(until_closed(&mut quiet), "");
        assert!(started.elapsed() < Duration::from_secs(5));

        // So does a body that stops coming.
        let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            slow,
            "PATCH /api/v1/settings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             {TOKEN_HEADER}: {TOKEN}\r\nContent-Length: 50\r\n\r\n{{"
        )
        .unwrap();
        let started = Instant::now();
        assert_eq!(until_closed(&mut slow), "");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_local_server_keeps_its_limits() {
        let port = limited_server();
        let send = |text: &str| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(text.as_bytes()).unwrap();
            until_closed(&mut stream)
        };
        let host = format!("Host: 127.0.0.1:{port}\r\n");
        // A head over 16 KiB.
        let big = send(&format!(
            "GET / HTTP/1.1\r\n{host}X-Big: {}\r\n\r\n",
            "a".repeat(front::MAX_HEAD + 10)
        ));
        assert!(big.starts_with("HTTP/1.1 431"), "{big}");
        // Too many headers.
        let many: String = (0..=front::MAX_HEADERS)
            .map(|i| format!("X-{i}: y\r\n"))
            .collect();
        let many = send(&format!("GET / HTTP/1.1\r\n{host}{many}\r\n"));
        assert!(many.starts_with("HTTP/1.1 431"), "{many}");
        // A body over the limit: refused before it is sent.
        let large = send(&format!(
            "PATCH /api/v1/settings HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
             Content-Length: {}\r\n\r\n",
            MAX_BODY + 1
        ));
        assert!(large.starts_with("HTTP/1.1 413"), "{large}");
        // Chunked bodies: a Content-Length is needed.
        let chunked = send(&format!(
            "POST /api/v1/scan HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
             Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ));
        assert!(chunked.starts_with("HTTP/1.1 411"), "{chunked}");
        // The token and host are still checked, before the body.
        let stranger = send(&format!("GET /api/v1/state HTTP/1.1\r\n{host}\r\n"));
        assert!(stranger.starts_with("HTTP/1.1 401"), "{stranger}");
        let rebound = send("GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n");
        assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");
        // Expect: 100-continue gets its go-ahead, then the answer.
        let body = r#"{"general":{"theme":"light"}}"#;
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "PATCH /api/v1/settings HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
             Expect: 100-continue\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        let mut first = [0u8; 25];
        stream.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n");
        stream.write_all(body.as_bytes()).unwrap();
        let answer = until_closed(&mut stream);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        // A kept-alive connection answers twice, then closes when idle.
        let mut kept = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            kept,
            "GET /api/v1/status HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\r\n\
             GET /api/v1/status HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\r\n"
        )
        .unwrap();
        let started = Instant::now();
        let both = until_closed(&mut kept);
        assert_eq!(both.matches("HTTP/1.1 200 OK").count(), 2, "{both}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn connections_over_the_cap_are_answered_busy() {
        let port = limited_server();
        // Fill every place with connections that send nothing yet.
        let held: Vec<TcpStream> = (0..MAX_LOCAL_CONNECTIONS)
            .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
            .collect();
        thread::sleep(Duration::from_millis(200));
        let mut extra = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            extra,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let busy = until_closed(&mut extra);
        assert!(busy.starts_with("HTTP/1.1 503"), "{busy}");
        assert!(busy.contains("busy"));
        drop(held);
        // Their places come back once they close (or time out).
        let mut later = String::new();
        for _ in 0..50 {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                stream,
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            later = until_closed(&mut stream);
            if later.starts_with("HTTP/1.1 200") {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(later.starts_with("HTTP/1.1 200"), "{later}");
    }

    #[test]
    fn identify_goes_to_the_device_s_node_and_diagnose_reads_it() {
        use crate::tunnel::message::{DevConnected, IdSource, Transport};
        use crate::web::model::{Link, Presented};
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let pad = "28:CD:C1:00:00:A1";
        let call = |method: &str, action: &str| {
            let url = format!("/api/v1/devices/{pad}/{action}");
            answer(w.handle(&request(method, &url, &[AUTH], "")))
        };
        assert_eq!(
            route("POST", "/api/v1/devices/28:cd:c1:00:00:a1/identify"),
            Route::IdentifyDevice(pad.into())
        );
        assert_eq!(
            route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/diagnose"),
            Route::DiagnoseDevice(pad.into())
        );
        let keys = "/api/v1/devices/28:cd:c1:00:00:a1/diagnose/keys";
        assert_eq!(route("GET", keys), Route::DiagnoseKeys(pad.into()));
        assert!(!lan::lan_allowed("GET", keys), "between servers only");
        assert_eq!(
            route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/identify"),
            Route::WrongMethod
        );
        assert_eq!(call("POST", "identify").status, 404, "not connected");
        assert_eq!(call("GET", "diagnose").status, 404, "not connected");
        shared.model().node_found("N2", Link::Usb);
        let dev = DevConnected {
            dev: 2,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            id_source: IdSource::UsbIf,
            vendor_id: 0x054C,
            product_id: 0x09CC,
            version: 0,
            name: "Wireless Controller".into(),
            descriptor: Vec::new(),
        };
        let presented = Presented {
            dev: &dev,
            family: "DualShock 4",
            busid: "1-1",
        };
        shared.model().device_connected("N2", &presented);
        assert_eq!(call("POST", "identify").status, 409, "can't rumble");
        shared.model().device_can_identify("N2", 2, true);
        let identify = call("POST", "identify");
        assert_eq!(identify.status, 202);
        assert_eq!(body(&identify), json!({"identifying": true, "ms": 300}));
        assert_eq!(shared.take_identify("N2"), vec![dev.address]);
        assert!(shared.take_identify("N2").is_empty(), "taken once");
        let diagnose = call("GET", "diagnose");
        assert_eq!(diagnose.status, 200);
        assert_eq!(body(&diagnose)["link"], "usb");
        assert_eq!(body(&diagnose)["controls"], Value::Null);
        assert_eq!(call("GET", "diagnose/keys").status, 404);

        // Passed on by another server: what is typed only if it asks for it,
        // which it does for an admin.
        let keyboard = DevConnected {
            dev: 3,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA2],
            vendor_id: 0x046D,
            // Generic desktop, keyboard.
            descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
            ..dev.clone()
        };
        let presented = Presented {
            dev: &keyboard,
            family: "Keyboard",
            busid: "1-2",
        };
        shared.model().device_connected("N2", &presented);
        let passed_on = |path: &str| {
            let path = format!("/api/v1/devices/28:CD:C1:00:00:A2/{path}");
            let (status, answer) = w.forwarded("GET", &path, Vec::new());
            assert_eq!(status, 200);
            serde_json::from_slice::<Value>(&answer).unwrap()
        };
        for path in ["diagnose", "diagnose?keys=1"] {
            let hidden = passed_on(path);
            assert_eq!(hidden["held"], Value::Null, "{path}");
            assert_eq!(hidden["keys_hidden"], true, "{path}");
        }
        assert_eq!(passed_on("diagnose/keys")["held"], json!([]));
    }

    #[test]
    fn reconnects_go_to_the_device_s_node_and_bluetooth_needs_0_11_1() {
        use crate::tunnel::message::{DevConnected, IdSource, Transport};
        use crate::web::model::{Link, Presented};
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let pad = "28:CD:C1:00:00:A1";
        let post = |action: &str| {
            let url = format!("/api/v1/devices/{pad}/{action}");
            answer(w.handle(&request("POST", &url, &[AUTH], "")))
        };
        let state = || w.state_json()["devices"][0].clone();
        assert_eq!(
            route("POST", "/api/v1/devices/28:cd:c1:00:00:a1/reconnect"),
            Route::ReconnectDevice(pad.into())
        );
        assert_eq!(
            route(
                "POST",
                "/api/v1/devices/28:cd:c1:00:00:a1/reconnect-bluetooth"
            ),
            Route::ReconnectBluetooth(pad.into())
        );
        assert_eq!(
            route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/reconnect"),
            Route::WrongMethod
        );
        assert_eq!(
            route("POST", "/api/v1/devices/nope/reconnect"),
            Route::NotFound
        );
        assert_eq!(post("reconnect").status, 404, "unknown");
        assert_eq!(post("reconnect-bluetooth").status, 404, "unknown");

        // Two nodes; the device is on N2, on firmware 0.11.0.
        let (to_n1, n1) = std::sync::mpsc::channel();
        let (to_n2, n2) = std::sync::mpsc::channel();
        shared.node_attached("N1", to_n1);
        shared.node_attached("N2", to_n2);
        for (serial, firmware) in [("N1", [0, 11, 1]), ("N2", [0, 11, 0])] {
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, firmware, 1, 4);
        }
        let dev = DevConnected {
            dev: 2,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            id_source: IdSource::UsbIf,
            vendor_id: 0x054C,
            product_id: 0x09CC,
            version: 0,
            name: "Wireless Controller".into(),
            descriptor: Vec::new(),
        };
        let presented = Presented {
            dev: &dev,
            family: "DualShock 4",
            busid: "1-1",
        };
        shared.model().device_connected("N2", &presented);
        assert_eq!(state()["reconnect_bluetooth"], false);
        let old = post("reconnect-bluetooth");
        assert_eq!(old.status, 409);
        assert!(body(&old)["error"]
            .as_str()
            .unwrap()
            .starts_with("Update the node first"));
        assert!(n2.try_recv().is_err());

        // "Reconnect": left for N2's thread; nothing sent over the tunnel.
        let reconnect = post("reconnect");
        assert_eq!(reconnect.status, 202);
        assert_eq!(body(&reconnect), json!({"reconnecting": true}));
        assert!(shared.take_reconnects("N1").is_empty());
        assert_eq!(shared.take_reconnects("N2"), vec![dev.address]);
        assert!(shared.take_reconnects("N2").is_empty(), "taken once");

        // N2 updated: DEV_DROP goes to N2 only.
        shared.model().node_hello("N2", [0, 11, 1], 1, 4);
        assert_eq!(state()["reconnect_bluetooth"], true);
        assert_eq!(state()["bluetooth_reconnect"], Value::Null);
        assert_eq!(post("reconnect-bluetooth").status, 202);
        assert_eq!(
            n2.try_recv().unwrap(),
            Message::DevDrop {
                address: dev.address
            }
        );
        assert!(n1.try_recv().is_err());
        assert_eq!(state()["bluetooth_reconnect"], "asked");
        assert!(shared.bluetooth_drop_disconnected(&dev.address));
        assert!(
            !shared.bluetooth_drop_disconnected(&dev.address),
            "only the disconnect that follows"
        );
        shared.model().device_disconnected("N2", 2);
        assert_eq!(state()["bluetooth_reconnect"], "dropped");
        assert_eq!(state()["reconnect_bluetooth"], false, "not connected");
        assert_eq!(post("reconnect").status, 404, "not connected");
        shared.bluetooth_drop_back(&dev.address);
        assert_eq!(state()["bluetooth_reconnect"], "back");

        // A node that says it wasn't connected.
        shared.model().device_connected("N2", &presented);
        assert_eq!(post("reconnect-bluetooth").status, 202);
        shared.dev_dropped("N2", &dev.address, 1);
        assert_eq!(state()["bluetooth_reconnect"], "not_connected");
        assert!(!shared.bluetooth_drop_disconnected(&dev.address));

        let url = format!("/api/v1/devices/{pad}/reconnect");
        let unauthorised = answer(w.handle(&request("POST", &url, &[], "")));
        assert_eq!(unauthorised.status, 401);

        // Forgetting a connected device drops its link too, on its node
        // only (owner: Forget did nothing while the controller was on).
        while n2.try_recv().is_ok() {}
        assert_eq!(post("forget").status, 200);
        let sent: Vec<Message> = n2.try_iter().collect();
        assert!(sent.contains(&Message::DevDrop {
            address: dev.address
        }));
        assert!(!n1.try_iter().any(|m| matches!(m, Message::DevDrop { .. })));
        // Not connected: nothing to drop.
        shared.model().device_disconnected("N2", 2);
        assert!(!shared.drop_forgotten(&dev.address));
    }
}
