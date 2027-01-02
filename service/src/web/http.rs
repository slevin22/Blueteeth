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

mod answers;
mod checks;
mod cluster;
mod devices;
mod nodes;
mod phones;
mod routes;
mod serve;
mod sign_in;
mod state;
#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests;

use std::net::IpAddr;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::SystemTime;

use answers::{asset_answer, no_node_logs, optional_body};
use log::info;
use routes::{changes_state, is_guests, path_of, GO, SIGN_IN, TOKEN_FOR_PAGE};
use serde_json::{json, Value};
use state::network_change;

use super::lan::{self, Lan};
use super::logs::line_json;
use super::{
    accounts, adapters, boards, computers, limited, oidc, testing, tools, window_files, Shared,
};
use crate::firmware::version_text;
use crate::tunnel::message::{setting, Message, WifiPassword};
use crate::updates::{self, Checker};

pub(crate) use answers::{error, json_answer, ok, refusable};
pub use answers::{Reply, SECURITY_HEADERS};
pub use checks::{
    fetch_site_ok, host_ok, lan_port, origin_ok, Tokens, OLD_TOKEN_HEADERS, TOKEN_HEADER,
};
pub use cluster::{client_may_ask, CLIENT_ONLY_SHOWS};
pub(crate) use routes::valid_serial;
pub use routes::{route, Route};
pub(crate) use serve::stream_events;
pub use serve::{
    open, serve_local, sse_frame, sse_head, start, Place, Places, Slot, DEFAULT_PORT, MAX_HANDLERS,
    MAX_LAN_STREAMS, MAX_LOCAL_CONNECTIONS, MAX_STREAMS, MAX_STREAMS_PER_SESSION,
};
pub(crate) use state::service_json;

/// Largest request body read.
pub const MAX_BODY: usize = 64 * 1024;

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
            Route::NodeLogs => match adapters::node_logs() {
                Ok(logs) => ok(&json!({ "logs": logs })),
                Err(e) => no_node_logs(&e),
            },
            Route::NodeLog(key, old, from) => match adapters::node_log_part(&key, old, from) {
                Ok(Some(p)) => ok(&json!({
                    "text": p.text, "end": p.end, "more": p.more, "size": p.size,
                })),
                Ok(None) => error(404, "there is no such software node's log"),
                Err(e) => no_node_logs(&e),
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
            Route::Inputs(pc) => self.inputs(pc.filter(|_| !passed_on).as_deref()),
            Route::Signal(Some(address)) => self.signal(&address, passed_on),
            Route::Radio(node, after) => self.radio(&node, after),
            Route::Capture(after, log) => {
                ok(&self.shared.capture_json(after, log, SystemTime::now()))
            }
            Route::WakeSwitch2 => {
                self.quick_edit(&request.body, |s, b| s.wake_switch2_asked(b, passed_on))
            }
            Route::NodeTv(serial) => self.quick_edit(&request.body, |s, b| s.node_tv(&serial, b)),
            Route::NodePad(serial) => self.quick_edit(&request.body, |s, b| s.node_pad(&serial, b)),
            Route::FindTvs => self.quick_edit(&request.body, |s, b| s.find_tvs(b)),
            Route::PairTv => {
                self.quick_edit(&request.body, |_, b| Shared::pair_tv(&self.shared, b))
            }
            Route::PatchTv(id) => self.quick_edit(&request.body, |s, b| s.patch_tv(&id, b)),
            Route::RemoveTv(id) => refusable(self.shared.remove_tv(&id), 200),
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
            Route::PreviewRebalance => refusable(self.shared.rebalance_preview(), 200),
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
            Route::PlaceSpot(id) => self.quick_edit(&request.body, |s, b| s.place_spot(&id, b)),
            Route::SetFloorPlan => self.quick_edit(&request.body, |s, b| s.set_floor_plan(b)),
            Route::RemoveSpot(id) => refusable(self.shared.remove_spot(id.as_deref()), 200),
            Route::AddButtons => self.quick_edit(&request.body, |s, b| s.add_button_profile(b)),
            Route::PatchButtons(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_button_profile(&id, b))
            }
            Route::RemoveButtons(id) => refusable(self.shared.remove_button_profile(&id), 200),
            Route::AddConsoleName => self.quick_edit(&request.body, |s, b| s.add_console_name(b)),
            Route::PatchConsoleName(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_console_name(&id, b))
            }
            Route::RemoveConsoleName(id) => refusable(self.shared.remove_console_name(&id), 200),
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
            Route::AddSentKeys => self.quick_edit(&request.body, |s, b| s.add_sent_keys(b)),
            Route::PatchSentKeys(id) => {
                self.quick_edit(&request.body, |s, b| s.patch_sent_keys(&id, b))
            }
            Route::RemoveSentKeys(id) => refusable(self.shared.remove_sent_keys(&id), 200),
            Route::RunSentKeys(id) => refusable(self.shared.run_sent_keys(&id), 200),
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
}
