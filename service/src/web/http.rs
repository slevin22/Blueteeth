//! The Roamba window's web server (gui-plan §1, §6): serves the page and its
//! JSON API on `127.0.0.1` only.
//!
//! Every request is checked first: its `Host` must be this server by
//! loopback address or `localhost` (which stops DNS rebinding), and an
//! `Origin`, if sent, must be this server too. The page's files need nothing
//! more (they hold no data). The API needs the window token, from the
//! session cookie the page gets when the tray opens it with `?token=`, or
//! from the `X-Roamba-Token` header (the tray's status requests).
//!
//! Requests are answered by [`Window::handle`], which doesn't touch the
//! network (so it's tested directly); [`start`] connects it to `tiny_http`,
//! one short-lived thread per request so an event stream blocks nothing.

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use serde_json::{json, Value};

use super::assets;
use super::boards;
use super::logs::line_json;
use super::settings::Config;
use super::time::rfc3339;
use super::token;
use super::Shared;
use crate::firmware::version_text;
use crate::tunnel::message::{Message, WifiPassword, MAX_SSID, MAX_WIFI_PASSWORD};

// =============================================================================
// Constants
// =============================================================================

/// The window's port (the tray's default).
pub const DEFAULT_PORT: u16 = 47_800;

/// Largest request body read.
pub const MAX_BODY: usize = 64 * 1024;

/// The session cookie's name.
pub const COOKIE: &str = "roamba_session";

/// The header the tray sends the token in.
pub const TOKEN_HEADER: &str = "X-Roamba-Token";

/// How often the event stream sends the state.
const STATE_INTERVAL: Duration = Duration::from_secs(1);

/// The service's version, as the page shows it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

const JSON: &str = "application/json";

/// Sent with every response.
const SECURITY_HEADERS: &[(&str, &str)] = &[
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
    /// `POST /api/v1/nodes/<serial>/update`: install the service's firmware.
    UpdateNode(String),
    /// `POST /api/v1/nodes/<serial>/bluetooth`: turn its Bluetooth on or off.
    SetNodeBluetooth(String),
    /// `POST /api/v1/boards/<drive>/flash`: install Roamba on a board in
    /// boot mode (the drive ID in capitals).
    FlashBoard(String),
    /// An API action that isn't built yet.
    NotYet,
    /// A known path with the wrong method.
    WrongMethod,
    /// Nothing here.
    NotFound,
}

/// The window's request handler.
pub struct Window {
    shared: Arc<Shared>,
    token: String,
    port: u16,
}

// =============================================================================
// Public API
// =============================================================================

/// Starts the web server on `127.0.0.1:<port>` in its own thread.
///
/// # Errors
/// If the port can't be opened.
pub fn start(shared: Arc<Shared>, token: String, port: u16) -> io::Result<()> {
    let server = tiny_http::Server::http(("127.0.0.1", port)).map_err(io::Error::other)?;
    if let Err(e) = boards::watch(shared.clone()) {
        warn!("window: can't look for boards in boot mode: {e}");
    }
    let window = Arc::new(Window::new(shared, token, port));
    thread::Builder::new()
        .name("window".into())
        .spawn(move || {
            for request in server.incoming_requests() {
                let window = window.clone();
                let spawned = thread::Builder::new()
                    .name("window request".into())
                    .spawn(move || serve(&window, request));
                if let Err(e) = spawned {
                    warn!("window: can't start a request thread: {e}");
                }
            }
        })?;
    Ok(())
}

impl Window {
    /// A handler for the server on `port`, accepting `token`.
    #[must_use]
    pub fn new(shared: Arc<Shared>, token: String, port: u16) -> Self {
        Self {
            shared,
            token,
            port,
        }
    }

    /// Answers one request.
    #[must_use]
    pub fn handle(&self, request: &Incoming) -> Reply {
        let header = |name: &str| header(&request.headers, name);
        if !host_ok(header("Host"), self.port) || !origin_ok(header("Origin"), self.port) {
            return Reply::Answer(error(403, "not allowed from here"));
        }
        let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        if request.method == "GET" && path == "/" {
            if let Some(given) = query_param(query, "token") {
                if token::matches(given, &self.token) {
                    return Reply::Answer(self.login());
                }
            }
        }
        let route = route(&request.method, &request.url);
        if path.starts_with("/api/") && !self.authorized(&request.headers) {
            return Reply::Answer(error(401, "open Roamba from the tray icon"));
        }
        if request.body_too_large {
            return Reply::Answer(error(413, "request too large"));
        }
        Reply::Answer(match route {
            Route::Asset(asset) => Answer {
                status: 200,
                content_type: Some(asset.content_type),
                headers: Vec::new(),
                body: asset.body.as_bytes().to_vec(),
            },
            Route::Status => {
                let config = self.shared.config();
                ok(&self.shared.model().status_json(&config))
            }
            Route::State => ok(&self.state_json()),
            Route::PatchDevice(address) => self.patch_device(&address, &request.body),
            Route::GetSettings => ok(&json!(self.shared.config().settings)),
            Route::PatchSettings => self.patch_settings(&request.body),
            Route::Log(after) => {
                let lines = self.shared.logs.after(after);
                let config = self.shared.config();
                let lines: Vec<Value> = lines.iter().map(|l| line_json(l, &config)).collect();
                ok(&json!({ "lines": lines }))
            }
            Route::Events => return Reply::Events,
            Route::Signal(Some(address)) => {
                ok(&self
                    .shared
                    .model()
                    .signal
                    .json(&address, Instant::now(), SystemTime::now()))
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
            Route::UpdateNode(serial) => match self.shared.start_update(&serial) {
                Ok(version) => {
                    let version = version_text(version);
                    info!("window: updating node {serial} to firmware {version}");
                    json_answer(202, &json!({ "updating": true, "version": version }))
                }
                Err(e) => error(409, &e.to_string()),
            },
            Route::SetNodeBluetooth(serial) => self.set_node_bluetooth(&serial, &request.body),
            Route::FlashBoard(drive) => match boards::start_flash(&self.shared, &drive) {
                Ok(version) => json_answer(
                    202,
                    &json!({ "flashing": true, "drive": drive, "version": version_text(version) }),
                ),
                Err(e) => error(409, &e.to_string()),
            },
            Route::NotYet => error(501, "not available yet"),
            Route::WrongMethod => error(405, "method not allowed"),
            Route::NotFound => error(404, "not found"),
        })
    }

    /// `GET /api/v1/state`.
    #[must_use]
    pub fn state_json(&self) -> Value {
        let service = json!({
            "version": VERSION,
            "usbip": true,
            "started": rfc3339(self.shared.started),
        });
        let available = self.shared.firmware().ok().map(|f| f.version_text());
        let config = self.shared.config();
        let model = self.shared.model();
        let mut state = model.state_json(&config, &service, Instant::now());
        drop(model);
        state["firmware_available"] = json!(available);
        state["boot_boards"] = self.shared.boards().json(Instant::now());
        state
    }

    fn authorized(&self, headers: &[(String, String)]) -> bool {
        let by_header =
            header(headers, TOKEN_HEADER).is_some_and(|t| token::matches(t, &self.token));
        let by_cookie = header(headers, "Cookie")
            .and_then(|c| cookie_value(c, COOKIE))
            .is_some_and(|t| token::matches(t, &self.token));
        by_header | by_cookie
    }

    fn login(&self) -> Answer {
        Answer {
            status: 303,
            content_type: None,
            headers: vec![
                (
                    "Set-Cookie",
                    format!("{COOKIE}={}; HttpOnly; SameSite=Strict; Path=/", self.token),
                ),
                ("Location", "/".into()),
            ],
            body: Vec::new(),
        }
    }

    fn patch_device(&self, address: &str, body: &[u8]) -> Answer {
        let patch = match parse_body(body) {
            Ok(patch) => patch,
            Err(answer) => return answer,
        };
        let mut config = self.shared.config();
        let mut next = config.clone();
        let applies = match next.patch_device(address, &patch) {
            Ok((_, applies)) => applies,
            Err(e) => return error(400, &e.to_string()),
        };
        if let Err(answer) = self.save(&next) {
            return answer;
        }
        *config = next;
        info!("window: settings of {address} changed ({})", keys(&patch));
        let device = self
            .shared
            .model()
            .device_json_by_address(address, &config, Instant::now());
        ok(&json!({ "device": device, "applies": applies }))
    }

    fn patch_settings(&self, body: &[u8]) -> Answer {
        let patch = match parse_body(body) {
            Ok(patch) => patch,
            Err(answer) => return answer,
        };
        let mut config = self.shared.config();
        let mut next = config.clone();
        let applies = match next.patch_settings(&patch) {
            Ok(applies) => applies,
            Err(e) => return error(400, &e.to_string()),
        };
        if let Err(answer) = self.save(&next) {
            return answer;
        }
        *config = next;
        info!("window: settings changed ({})", keys(&patch));
        ok(&json!({ "settings": config.settings, "applies": applies }))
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
        let password = WifiPassword::new(join.password.into_bytes());
        if join.ssid.is_empty() || join.ssid.len() > MAX_SSID {
            return error(400, "The network name must be 1 to 32 bytes");
        }
        if !password.is_empty() && !(8..=MAX_WIFI_PASSWORD).contains(&password.len()) {
            return error(
                400,
                "The password must be 8 to 63 characters (or empty for an open network)",
            );
        }
        let message = Message::WifiSetup {
            ssid: join.ssid.into_bytes(),
            password,
        };
        self.send_wifi(serial, message, "join a Wi-Fi network")
    }

    /// Keeps the owner's wish for a node's Bluetooth, and sends it at once
    /// if the node is connected; otherwise it's applied when it connects.
    fn set_node_bluetooth(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        struct Switch {
            enabled: bool,
        }
        let Ok(switch) = serde_json::from_slice::<Switch>(body) else {
            return error(400, "send {\"enabled\": true} or {\"enabled\": false}");
        };
        if !switch.enabled && self.shared.model().bluetooth_supported(serial) == Some(false) {
            return error(
                409,
                "Needs node firmware 0.9.2 — update it from the Firmware box",
            );
        }
        {
            let mut config = self.shared.config();
            let mut next = config.clone();
            next.set_node_bluetooth(serial, switch.enabled);
            if let Err(answer) = self.save(&next) {
                return answer;
            }
            *config = next;
        }
        let sent = self.shared.send_bluetooth(serial, switch.enabled);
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

    fn send_wifi(&self, serial: &str, message: Message, what: &str) -> Answer {
        match self.shared.send_wifi_setup(serial, message) {
            Ok(()) => {
                info!("window: asked node {serial} to {what}");
                json_answer(202, &json!({ "sent": true }))
            }
            Err(e) => error(409, &e.to_string()),
        }
    }

    /// Saves the settings; nothing changes if that fails.
    fn save(&self, config: &Config) -> Result<(), Answer> {
        let Some(path) = &self.shared.config_path else {
            return Ok(());
        };
        config.save(path).map_err(|e| {
            warn!("window: can't save {}: {e}", path.display());
            error(500, &format!("couldn't save the settings: {e}"))
        })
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
            ["settings"] => match method {
                "GET" => Route::GetSettings,
                "PATCH" => Route::PatchSettings,
                _ => Route::WrongMethod,
            },
            ["devices", address] => match parse_address(address) {
                Some(address) => only("PATCH", Route::PatchDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "forget"] if parse_address(address).is_some() => {
                only("POST", Route::NotYet)
            }
            ["scan"] => match method {
                "POST" | "DELETE" => Route::NotYet,
                _ => Route::WrongMethod,
            },
            ["pair"] => only("POST", Route::NotYet),
            ["boards", drive, "flash"] if boards::valid_drive(drive) => {
                only("POST", Route::FlashBoard(drive.to_ascii_uppercase()))
            }
            ["nodes", serial, "update"] if valid_serial(serial) => {
                only("POST", Route::UpdateNode((*serial).to_owned()))
            }
            ["nodes", serial, "bluetooth"] if valid_serial(serial) => {
                only("POST", Route::SetNodeBluetooth((*serial).to_owned()))
            }
            ["nodes", serial, "wifi"] if valid_serial(serial) => match method {
                "POST" => Route::SetNodeWifi((*serial).to_owned()),
                "DELETE" => Route::ForgetNodeWifi((*serial).to_owned()),
                _ => Route::WrongMethod,
            },
            ["nodes", serial, "wifi", "scan"] if valid_serial(serial) => {
                only("POST", Route::ScanNodeWifi((*serial).to_owned()))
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

/// The value of cookie `name` in a `Cookie` header.
#[must_use]
pub fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key.trim() == name).then(|| value.trim().trim_matches('"'))
    })
}

/// A Bluetooth address, `AA:BB:CC:DD:EE:FF` (either case), in capitals.
#[must_use]
pub fn parse_address(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.split(':').collect();
    let ok = parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    ok.then(|| text.to_ascii_uppercase())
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

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// A node serial as the URL gives it: 1 to 32 ASCII letters and digits.
fn valid_serial(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn ok(value: &Value) -> Answer {
    json_answer(200, value)
}

fn error(status: u16, text: &str) -> Answer {
    json_answer(status, &json!({ "error": text }))
}

fn json_answer(status: u16, value: &Value) -> Answer {
    Answer {
        status,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: value.to_string().into_bytes(),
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

/// Reads one request, answers it, and streams events if asked.
fn serve(window: &Window, mut request: tiny_http::Request) {
    let mut incoming = Incoming {
        method: request.method().as_str().to_owned(),
        url: request.url().to_owned(),
        headers: request
            .headers()
            .iter()
            .map(|h| {
                (
                    h.field.as_str().as_str().to_owned(),
                    h.value.as_str().to_owned(),
                )
            })
            .collect(),
        ..Incoming::default()
    };
    let limit = u64::try_from(MAX_BODY).unwrap_or(u64::MAX) + 1;
    if request
        .as_reader()
        .take(limit)
        .read_to_end(&mut incoming.body)
        .is_err()
    {
        incoming.body.clear();
    }
    if incoming.body.len() > MAX_BODY {
        incoming.body_too_large = true;
        incoming.body.clear();
    }
    match handle_and_wipe(window, &mut incoming) {
        Reply::Answer(answer) => {
            let mut response = tiny_http::Response::from_data(answer.body)
                .with_status_code(tiny_http::StatusCode(answer.status));
            let content_type = answer.content_type.map(|t| ("Content-Type", t.to_owned()));
            let extra = answer.headers.into_iter().chain(content_type);
            let security = SECURITY_HEADERS.iter().map(|(n, v)| (*n, (*v).to_owned()));
            for (name, value) in extra.chain(security) {
                if let Ok(header) = tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes())
                {
                    response.add_header(header);
                }
            }
            let _ = request.respond(response); // the client may have gone
        }
        Reply::Events => stream_events(window, request.into_writer()),
    }
}

/// Answers one request, then zeroes its body: it may have held a Wi-Fi
/// password.
fn handle_and_wipe(window: &Window, incoming: &mut Incoming) -> Reply {
    let reply = window.handle(incoming);
    incoming.body.fill(0);
    std::hint::black_box(&mut incoming.body);
    reply
}

/// Sends the state about once a second and each new log line, until the
/// client goes away.
fn stream_events(window: &Window, mut out: Box<dyn Write + Send>) {
    let send = |out: &mut Box<dyn Write + Send>, text: &str| {
        out.write_all(text.as_bytes()).and_then(|()| out.flush())
    };
    if send(&mut out, &sse_head()).is_err() || send(&mut out, "retry: 2000\n\n").is_err() {
        return;
    }
    let logs = window.shared.logs.clone();
    let mut seq = logs.last_seq();
    let mut next_state = Instant::now();
    loop {
        if Instant::now() >= next_state {
            let frame = sse_frame("state", &window.state_json().to_string());
            if send(&mut out, &frame).is_err() {
                return;
            }
            next_state = Instant::now() + STATE_INTERVAL;
        }
        let lines = logs.wait_after(seq, next_state.saturating_duration_since(Instant::now()));
        if lines.is_empty() {
            continue;
        }
        let frames: String = {
            let config = window.shared.config();
            lines
                .iter()
                .map(|l| sse_frame("log", &line_json(l, &config).to_string()))
                .collect()
        };
        if let Some(last) = lines.last() {
            seq = last.seq;
        }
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
    use crate::web::logs::LogRing;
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
    fn cookies_are_parsed() {
        assert_eq!(
            cookie_value("a=1; roamba_session=xyz; b=2", COOKIE),
            Some("xyz")
        );
        assert_eq!(cookie_value("roamba_session=xyz", COOKIE), Some("xyz"));
        assert_eq!(cookie_value("other_roamba_session=xyz", COOKIE), None);
        assert_eq!(cookie_value("", COOKIE), None);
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
        assert_eq!(body(&header)["service"]["usbip"], true);
        let cookie = format!("{COOKIE}={TOKEN}");
        let by_cookie = answer(w.handle(&request(
            "GET",
            "/api/v1/status",
            &[("Cookie", &cookie)],
            "",
        )));
        assert_eq!(body(&by_cookie), json!({"nodes": [], "devices": []}));
        let file = answer(w.handle(&request("GET", "/app.js", &[], "")));
        assert_eq!(file.status, 200, "files need no token");
    }

    #[test]
    fn the_token_in_the_address_becomes_a_cookie() {
        let w = window();
        let login = answer(w.handle(&request("GET", &format!("/?token={TOKEN}"), &[], "")));
        assert_eq!(login.status, 303);
        assert!(login.headers.contains(&("Location", "/".into())));
        assert!(login.headers.contains(&(
            "Set-Cookie",
            format!("{COOKIE}={TOKEN}; HttpOnly; SameSite=Strict; Path=/")
        )));
        let wrong = answer(w.handle(&request("GET", "/?token=nope", &[], "")));
        assert_eq!(wrong.status, 200, "the page, which says to use the tray");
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
            route("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/forget"),
            Route::NotYet
        );
        assert_eq!(route("POST", "/api/v1/scan"), Route::NotYet);
        assert_eq!(route("POST", "/api/v1/pair"), Route::NotYet);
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
        assert_eq!(device["applies"], "stored");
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
    fn node_wifi_scan_is_sent_only_to_a_node_on_usb_with_new_firmware() {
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

        assert_eq!(post().status, 409, "not on USB");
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
        assert_eq!(post().status, 409, "only over USB");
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
        use crate::firmware::tests::{image, uf2};
        use crate::web::model::{Link, UpdatePhase};
        let dir = std::env::temp_dir().join(format!("roamba-ota-http-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("roamba_m4.uf2");
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let w = Window::new(shared.clone(), TOKEN.into(), PORT);
        let url = "/api/v1/nodes/N1/update";
        let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));
        let state = || {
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

        std::fs::write(&file, uf2(&image("roamba_m4", Some("0.9.1"), 3000))).unwrap();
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
        let not_yet = answer(w.handle(&request("POST", "/api/v1/scan", &[AUTH], "")));
        assert_eq!(
            (not_yet.status, body(&not_yet)),
            (501, json!({"error": "not available yet"}))
        );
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
        assert_eq!(
            body(&empty),
            json!({"device": "AA:BB:CC:DD:EE:01", "window_s": 600, "nodes": []})
        );
        w.shared
            .model()
            .signal
            .record("AA:BB:CC:DD:EE:01", "N1", Some(-61), Instant::now());
        let got = body(&answer(w.handle(&request("GET", url, &[AUTH], ""))));
        assert_eq!(got["nodes"][0]["node"], "N1");
        assert_eq!(got["nodes"][0]["points"][0][1], -61);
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
        start(shared, TOKEN.into(), port).unwrap();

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
    }
}
