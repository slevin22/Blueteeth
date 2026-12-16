//! Asks the service how things stand, over its local API on 127.0.0.1.

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use log::debug;

use crate::notify::{Detail, STATE_PATH};
use crate::settings::TraySettings;
use crate::status::{STATUS_PATH, ServiceState, Status};
use crate::token;

// =============================================================================
// Constants
// =============================================================================

/// Header carrying the window token.
const TOKEN_HEADER: &str = "X-Roamba-Token";

/// The service is on this machine, so anything slower means it's stuck.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The window's settings: the tray reads those it acts on, and writes
/// "Start with Windows".
const SETTINGS_PATH: &str = "/api/v1/settings";

#[derive(Debug, serde::Serialize)]
struct AutostartPatch {
    general: AutostartGeneral,
}

#[derive(Debug, serde::Serialize)]
struct AutostartGeneral {
    autostart: bool,
}

// =============================================================================
// Types
// =============================================================================

/// A client for one service address.
pub struct Client {
    agent: ureq::Agent,
    status_url: String,
    settings_url: String,
    state_url: String,
    page_url: String,
    /// The window token last read from the service's file.
    token: Mutex<Option<String>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Client {
    /// A client for the service on this port of 127.0.0.1.
    #[must_use]
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .proxy(None) // never send localhost traffic through a proxy
            .build()
            .into();
        Self {
            agent,
            status_url: format!("http://127.0.0.1:{port}{STATUS_PATH}"),
            settings_url: format!("http://127.0.0.1:{port}{SETTINGS_PATH}"),
            state_url: format!("http://127.0.0.1:{port}{STATE_PATH}"),
            page_url: format!("http://127.0.0.1:{port}/"),
            token: Mutex::new(None),
        }
    }

    /// The cached token, reading the file if there isn't one yet.
    fn token(&self) -> Option<String> {
        let mut cached = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        if cached.is_none() {
            *cached = token::read();
        }
        cached.clone()
    }

    /// Forgets the cached token, so the next use reads the file again.
    fn forget_token(&self) {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The web page's address with the window token, and `route` (such as
    /// `/add`, for the page's `#/add`) after the `#`. `None` when there is
    /// no token: the service isn't running.
    #[must_use]
    pub fn page(&self, route: Option<&str>) -> Option<String> {
        let token = token::url_encode(&self.token()?);
        let hash = route.map_or_else(String::new, |r| format!("#{r}"));
        Some(format!("{}?token={token}{hash}", self.page_url))
    }

    /// The window's settings the tray acts on, if the service answers.
    #[must_use]
    pub fn settings(&self) -> Option<TraySettings> {
        let token = self.token()?;
        match self
            .agent
            .get(&self.settings_url)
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
        let token = self.token()?;
        match self
            .agent
            .get(&self.state_url)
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
        let Some(token) = self.token() else {
            return false;
        };
        let patch = AutostartPatch {
            general: AutostartGeneral { autostart: on },
        };
        match self
            .agent
            .patch(&self.settings_url)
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

    /// Asks the service for its status. Any failure (not running, no token
    /// file, an error reply, a reply that doesn't parse) counts as
    /// unreachable; the reason is logged at debug level. A 401 means the
    /// service has a new token, so the file is read again once.
    #[must_use]
    pub fn fetch(&self) -> ServiceState {
        for attempt in 0..2 {
            let Some(token) = self.token() else {
                debug!("no window token file; the service isn't running");
                return ServiceState::Unreachable;
            };
            let reply = self
                .agent
                .get(&self.status_url)
                .header(TOKEN_HEADER, &token)
                .call()
                .and_then(|mut response| response.body_mut().read_json::<Status>());
            match reply {
                Ok(status) => return ServiceState::Running(status),
                Err(ureq::Error::StatusCode(401)) => {
                    debug!(
                        "status request to {} got 401; rereading the token",
                        self.status_url
                    );
                    self.forget_token();
                    if attempt == 1 {
                        break;
                    }
                }
                Err(e) => {
                    debug!("status request to {} failed: {e}", self.status_url);
                    return ServiceState::Unreachable;
                }
            }
        }
        ServiceState::Unreachable
    }
}
