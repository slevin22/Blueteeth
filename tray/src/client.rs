//! Asks the service how things stand, over its local API on 127.0.0.1.

// =============================================================================
// Imports
// =============================================================================

use std::time::Duration;

use log::debug;

use crate::status::{STATUS_PATH, ServiceState, Status};

// =============================================================================
// Constants
// =============================================================================

/// The service is on this machine, so anything slower means it's stuck.
const TIMEOUT: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// A client for one service address.
pub struct Client {
    agent: ureq::Agent,
    status_url: String,
    page_url: String,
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
            page_url: format!("http://127.0.0.1:{port}/"),
        }
    }

    /// The web page's address, with `path` (no leading slash) appended.
    #[must_use]
    pub fn page(&self, path: &str) -> String {
        format!("{}{path}", self.page_url)
    }

    /// Asks the service for its status. Any failure (not running, an error
    /// reply, a reply that doesn't parse) counts as unreachable; the reason is
    /// logged at debug level.
    #[must_use]
    pub fn fetch(&self) -> ServiceState {
        let reply = self
            .agent
            .get(&self.status_url)
            .call()
            .and_then(|mut response| response.body_mut().read_json::<Status>());
        match reply {
            Ok(status) => ServiceState::Running(status),
            Err(e) => {
                debug!("status request to {} failed: {e}", self.status_url);
                ServiceState::Unreachable
            }
        }
    }
}
