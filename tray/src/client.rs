//! Asks the service how things stand, over its local API on 127.0.0.1.

// =============================================================================
// Imports
// =============================================================================

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use log::debug;
use serde_json::{Value, json};

use crate::notify::{Detail, STATE_PATH};
use crate::popup::Answer;
use crate::settings::TraySettings;
use crate::status::{DEFAULT_PORT, STATUS_PATH, ServiceState, Status};
use crate::token;

// =============================================================================
// Constants
// =============================================================================

/// Header carrying the window token.
const TOKEN_HEADER: &str = "X-Blueteeth-Token";

/// The service is on this machine, so anything slower means it's stuck.
const TIMEOUT: Duration = Duration::from_secs(1);

/// Stealing a device, and playing none here, save the settings and share
/// them, which can take longer than reading.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// The service holds the question for the next pop-up for 20 seconds.
const POPUP_TIMEOUT: Duration = Duration::from_secs(30);

/// The window's settings: the tray reads those it acts on, and writes
/// "Start with Windows".
const SETTINGS_PATH: &str = "/api/v1/settings";

/// The file beside the token where the service writes the window's port
/// (Settings \u{2192} Advanced \u{2192} Window port).
const PORT_FILE: &str = "window-port";

#[derive(Debug, serde::Serialize)]
struct AutostartPatch {
    general: AutostartGeneral,
}

#[derive(Debug, serde::Serialize)]
struct AutostartGeneral {
    autostart: bool,
}

#[derive(Debug, serde::Deserialize)]
struct PlaysReply {
    /// From a service since 0.9.0.
    #[serde(default)]
    moved: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct QuickReply {
    to: String,
}

// =============================================================================
// Types
// =============================================================================

/// What [`Client::steal`] did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Stolen {
    /// The device's name.
    pub name: String,
    /// The computer it played on.
    pub from: String,
}

/// Why the service refused.
#[derive(Debug, serde::Deserialize)]
struct Refusal {
    error: String,
}

/// A client for the service on 127.0.0.1.
pub struct Client {
    agent: ureq::Agent,
    /// A port given on the command line; `None` follows the service's
    /// port file.
    fixed: Option<u16>,
    /// The window token last read from the service's file, and the port
    /// read with it.
    token: Mutex<Option<(String, u16)>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Client {
    /// A client for the service on 127.0.0.1: on `port` if it isn't the
    /// default (`--port`), else on the port the service wrote beside its
    /// token ([`port_from`]), or the default without that file.
    #[must_use]
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .proxy(None) // never send localhost traffic through a proxy
            .build()
            .into();
        Self {
            agent,
            fixed: (port != DEFAULT_PORT).then_some(port),
            token: Mutex::new(None),
        }
    }

    /// The cached token and port, reading the files if there isn't one yet.
    fn current(&self) -> Option<(String, u16)> {
        let mut cached = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        if cached.is_none() {
            let port = self.fixed.unwrap_or_else(|| {
                token::default_path()
                    .and_then(|path| port_from(&path))
                    .unwrap_or(DEFAULT_PORT)
            });
            *cached = token::read().map(|t| (t, port));
        }
        cached.clone()
    }

    /// `path` on the service, with the token, if there is one.
    fn url(&self, path: &str) -> Option<(String, String)> {
        let (token, port) = self.current()?;
        Some((format!("http://127.0.0.1:{port}{path}"), token))
    }

    /// Forgets the cached token and port, so the next use reads the files
    /// again.
    fn forget_token(&self) {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Sends a request to `path` with the token; on a 401 (the service has
    /// a new one) reads the file again and sends it once more. `send` takes
    /// the address and the token. `None` when there is no token.
    fn authorized<T>(
        &self,
        path: &str,
        send: impl Fn(&str, &str) -> Result<T, ureq::Error>,
    ) -> Option<Result<T, ureq::Error>> {
        retry_on_401(
            || self.url(path).map(|(url, token)| send(&url, &token)),
            || self.forget_token(),
        )
    }

    /// The web page's address with the window token, and `route` (such as
    /// `/add`, for the page's `#/add`): see [`page_address`]. `None` when
    /// there is no token: the service isn't running.
    #[must_use]
    pub fn page(&self, route: Option<&str>) -> Option<String> {
        let (page_url, token) = self.url("/")?;
        Some(page_address(&page_url, &token, route))
    }

    /// Has the open window go to `route`, or home. A service that can't leaves
    /// it where it is.
    pub fn send_window(&self, route: Option<&str>) {
        let to = json!({ "route": route.unwrap_or("/") });
        if let Err(e) = self.post("/api/v1/go", Some(&to)) {
            debug!("the window stays on its page: {e}");
        }
    }

    /// The window's settings the tray acts on, if the service answers.
    #[must_use]
    pub fn settings(&self) -> Option<TraySettings> {
        let (settings_url, token) = self.url(SETTINGS_PATH)?;
        match self
            .agent
            .get(&settings_url)
            .header(TOKEN_HEADER, &token)
            .call()
            .and_then(|mut r| r.body_mut().read_json::<TraySettings>())
        {
            Ok(settings) => Some(settings),
            Err(e) => {
                debug!("settings request failed: {e}");
                None
            }
        }
    }

    /// The service's full state, as far as notifications need it, if the
    /// service answers.
    #[must_use]
    pub fn state_detail(&self) -> Option<Detail> {
        let (state_url, token) = self.url(STATE_PATH)?;
        match self
            .agent
            .get(&state_url)
            .header(TOKEN_HEADER, &token)
            .call()
            .and_then(|mut r| r.body_mut().read_json::<Detail>())
        {
            Ok(detail) => Some(detail),
            Err(e) => {
                debug!("state request failed: {e}");
                None
            }
        }
    }

    /// Records a change made from the tray menu in the window's settings, so
    /// the two agree. Returns whether the service took it.
    pub fn set_autostart_setting(&self, on: bool) -> bool {
        let Some((settings_url, token)) = self.url(SETTINGS_PATH) else {
            return false;
        };
        let patch = AutostartPatch {
            general: AutostartGeneral { autostart: on },
        };
        match self
            .agent
            .patch(&settings_url)
            .header(TOKEN_HEADER, &token)
            .send_json(&patch)
        {
            Ok(_) => true,
            Err(e) => {
                debug!("settings change failed: {e}");
                false
            }
        }
    }

    /// "Steal device": has the device at `address` play on this computer.
    /// Its name, and the computer it played on.
    ///
    /// # Errors
    /// Why not, in the service's words where it gave any.
    pub fn steal(&self, address: &str) -> Result<Stolen, String> {
        self.post(&format!("/api/v1/devices/{address}/play-here"), None)?
            .read_json()
            .map_err(|e| e.to_string())
    }

    /// Has devices play on `server` (this PC, by its id), or not. Answers
    /// the names of what could play there again.
    ///
    /// # Errors
    /// Why not, in the service's words where it gave any.
    pub fn set_plays(&self, server: &str, on: bool) -> Result<Vec<String>, String> {
        let path = format!("/api/v1/computers/{server}/plays");
        self.post(&path, Some(&json!({ "on": on })))?
            .read_json::<PlaysReply>()
            .map(|r| r.moved)
            .map_err(|e| e.to_string())
    }

    /// Has what moved away from `server` play there again, or stay (`yes`
    /// false: it isn't offered any more).
    ///
    /// # Errors
    /// Why not, in the service's words where it gave any.
    pub fn bring_back(&self, server: &str, yes: bool) -> Result<(), String> {
        let path = format!("/api/v1/computers/{server}/bring-back");
        self.post(&path, Some(&json!({ "yes": yes }))).map(|_| ())
    }

    /// Undoes [`Self::steal`].
    ///
    /// # Errors
    /// Why not, in the service's words where it gave any.
    pub fn give_back(&self, address: &str) -> Result<(), String> {
        self.post(&format!("/api/v1/devices/{address}/give-back"), None)
            .map(|_| ())
    }

    /// Runs the quick switch `id`; the name of the computer it moved its
    /// devices to.
    ///
    /// # Errors
    /// Why not, in the service's words where it gave any.
    pub fn run_quick(&self, id: &str) -> Result<String, String> {
        self.post(&format!("/api/v1/quick-switches/{id}/run"), None)?
            .read_json::<QuickReply>()
            .map(|r| r.to)
            .map_err(|e| e.to_string())
    }

    /// Waits for the pop-up after number `after`, or asks which was the last.
    /// `None` when the service doesn't answer, or is one up to 0.8.0.
    #[must_use]
    pub fn next_popup(&self, after: Option<u64>) -> Option<Answer> {
        let after = after.map_or_else(String::new, |n| format!("?after={n}"));
        let (url, token) = self.url(&format!("/api/v1/popup{after}"))?;
        let answer = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(POPUP_TIMEOUT))
            .build()
            .header(TOKEN_HEADER, &token)
            .call()
            .and_then(|mut r| r.body_mut().read_json::<Answer>());
        match answer {
            Ok(answer) => Some(answer),
            Err(e) => {
                debug!("waiting for a pop-up failed: {e}");
                self.forget_token();
                None
            }
        }
    }

    /// Answers an automation's question.
    ///
    /// # Errors
    /// Why not, in the service's words: its time was up, say.
    pub fn answer(&self, id: &str, yes: bool) -> Result<(), String> {
        let path = format!("/api/v1/automations/asks/{id}");
        self.post(&path, Some(&json!({ "yes": yes }))).map(|_| ())
    }

    /// Tells the service which of the programs it asked about run here
    /// (`crate::programs::report`).
    ///
    /// # Errors
    /// Why not.
    pub fn report_programs(&self, report: &Value) -> Result<(), String> {
        self.post("/api/v1/programs", Some(report)).map(|_| ())
    }

    /// Posts `body` to `path`, and answers the reply's body.
    fn post(&self, path: &str, body: Option<&Value>) -> Result<ureq::Body, String> {
        let gone = || "The Blueteeth service isn't answering".to_owned();
        let sent = self.authorized(path, |url, token| {
            let request = self
                .agent
                .post(url)
                .config()
                .timeout_global(Some(CHANGE_TIMEOUT))
                .http_status_as_error(false) // a refusal says why
                .build()
                .header(TOKEN_HEADER, token);
            let reply = match body {
                Some(body) => request.send_json(body),
                None => request.send_empty(),
            }?;
            match reply.status().as_u16() {
                401 => Err(ureq::Error::StatusCode(401)),
                _ => Ok(reply),
            }
        });
        let mut reply = sent.ok_or_else(gone)?.map_err(|e| {
            debug!("request to {path} failed: {e}");
            self.forget_token();
            match e {
                ureq::Error::StatusCode(code) => format!("The service answered {code}"),
                _ => gone(),
            }
        })?;
        let status = reply.status();
        if status.is_success() {
            return Ok(reply.into_body());
        }
        Err(reply
            .body_mut()
            .read_json::<Refusal>()
            .map_or_else(|_| format!("The service answered {status}"), |r| r.error))
    }

    /// Asks the service for its status. Any failure (not running, no token
    /// file, an error reply, a reply that doesn't parse) counts as
    /// unreachable; the reason is logged at debug level. A 401 means the
    /// service has a new token, so the file is read again once; when it
    /// can't be reached, the token and port files are read again at the
    /// next try (it may have restarted on another port).
    #[must_use]
    pub fn fetch(&self) -> ServiceState {
        let reply = self.authorized(STATUS_PATH, |url, token| {
            self.agent
                .get(url)
                .header(TOKEN_HEADER, token)
                .call()
                .and_then(|mut response| response.body_mut().read_json::<Status>())
        });
        match reply {
            Some(Ok(status)) => return ServiceState::Running(status),
            Some(Err(e)) => {
                debug!("status request failed: {e}");
                self.forget_token();
            }
            None => debug!("no window token file; the service isn't running"),
        }
        ServiceState::Unreachable
    }
}

/// Calls `send`, and once more after `forget` if it was refused with a 401.
/// `None` from `send`: there is nothing to send with.
fn retry_on_401<T>(
    send: impl Fn() -> Option<Result<T, ureq::Error>>,
    forget: impl FnOnce(),
) -> Option<Result<T, ureq::Error>> {
    match send() {
        Some(Err(ureq::Error::StatusCode(401))) => {
            debug!("request got 401; reading the token again");
            forget();
            send()
        }
        other => other,
    }
}

/// The window's port the service wrote beside the token at `token_path`
/// (`window-port`), if that file is there and holds a port.
#[must_use]
pub fn port_from(token_path: &Path) -> Option<u16> {
    parse_port(&std::fs::read_to_string(port_path(token_path)).ok()?)
}

/// The port file beside the token at `token_path`.
#[must_use]
pub fn port_path(token_path: &Path) -> PathBuf {
    token_path.with_file_name(PORT_FILE)
}

/// A port file's text: its first line, a port from 1024 up.
#[must_use]
pub fn parse_port(text: &str) -> Option<u16> {
    text.lines()
        .next()?
        .trim()
        .parse()
        .ok()
        .filter(|p| *p >= 1024)
}

/// The page at `page_url` with `token` after the `#`, never in the path
/// or query (so it isn't sent to the server, nor kept in its logs): `#t=<token>`,
/// then `&r=<route>` for a page such as `/add`. The page moves the token
/// into its session storage and takes it out of the address at once.
#[must_use]
pub fn page_address(page_url: &str, token: &str, route: Option<&str>) -> String {
    let token = token::url_encode(token);
    let route = route.map_or_else(String::new, |r| format!("&r={r}"));
    format!("{page_url}#t={token}{route}")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn the_window_port_is_read_beside_the_token() {
        assert_eq!(parse_port("47900\n"), Some(47_900));
        assert_eq!(parse_port(" 47800 \r\nextra"), Some(47_800));
        assert_eq!(parse_port(""), None);
        assert_eq!(parse_port("80"), None);
        assert_eq!(parse_port("port"), None);
        let dir = std::env::temp_dir().join(format!("blueteeth-tray-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("window-token");
        assert_eq!(port_path(&token), dir.join("window-port"));
        assert_eq!(port_from(&token), None, "no file: the default is used");
        std::fs::write(dir.join("window-port"), "47900\n").unwrap();
        assert_eq!(port_from(&token), Some(47_900));
        std::fs::remove_dir_all(&dir).unwrap();
        // A port given on the command line is kept.
        assert_eq!(Client::new(47_950).fixed, Some(47_950));
        assert_eq!(Client::new(DEFAULT_PORT).fixed, None);
    }

    #[test]
    fn a_401_is_tried_once_more_and_nothing_else_is() {
        let run = |codes: &[u16]| {
            let (sent, forgot) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let reply = retry_on_401(
                || {
                    let code = codes.get(sent.replace(sent.get() + 1)).copied();
                    code.map(|c| match c {
                        200 => Ok(()),
                        c => Err(ureq::Error::StatusCode(c)),
                    })
                },
                || forgot.set(forgot.get() + 1),
            );
            (reply.map(|r| r.is_ok()), sent.get(), forgot.get())
        };
        assert_eq!(run(&[200]), (Some(true), 1, 0));
        assert_eq!(run(&[401, 200]), (Some(true), 2, 1));
        assert_eq!(run(&[401, 401, 200]), (Some(false), 2, 1), "only once");
        assert_eq!(run(&[500, 200]), (Some(false), 1, 0));
        assert_eq!(run(&[]), (None, 1, 0), "no token");
    }

    #[test]
    fn the_token_goes_after_the_hash() {
        let page = "http://127.0.0.1:47800/";
        assert_eq!(
            page_address(page, "ab12", None),
            "http://127.0.0.1:47800/#t=ab12"
        );
        assert_eq!(
            page_address(page, "ab12", Some("/add")),
            "http://127.0.0.1:47800/#t=ab12&r=/add"
        );
        assert_eq!(
            page_address(page, "a&b", None),
            "http://127.0.0.1:47800/#t=a%26b",
            "encoded"
        );
        assert!(!page_address(page, "ab12", None).contains('?'));
    }
}
