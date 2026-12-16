//! The window's MQTT routes, on this PC only (`/api/v1/mqtt…` isn't a
//! route phones and tablets may use: `crate::web::lan::lan_allowed`
//! refuses paths it doesn't know).
//!
//! - `GET /api/v1/mqtt`: the connection's [`Status`], and `password`:
//!   `set`, `none`, or `other_broker` (one is stored, for another host,
//!   port or user name, so it isn't sent). Never the password.
//! - `POST /api/v1/mqtt/password` `{"password": "…"}`: stores it for the
//!   broker in the settings now (empty removes it). Nothing is logged but
//!   that it changed.
//! - `DELETE /api/v1/mqtt/password`: removes it.

// =============================================================================
// Imports
// =============================================================================

use log::{info, warn};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::client::{self, Status};
use super::secrets::{PasswordError, PasswordState, Secrets};
use crate::web::http::Answer;
use crate::web::Shared;

// =============================================================================
// Public API
// =============================================================================

/// Answers `method` `path` if it's an MQTT route; `None` otherwise.
#[must_use]
pub fn answer(shared: &Shared, method: &str, path: &str, body: &[u8]) -> Option<Answer> {
    answer_with(
        shared,
        &Secrets::default_dir(),
        &client::status(),
        method,
        path,
        body,
    )
}

/// [`answer`] with these secrets and status (tests).
#[must_use]
pub fn answer_with(
    shared: &Shared,
    secrets: &Secrets,
    status: &Status,
    method: &str,
    path: &str,
    body: &[u8],
) -> Option<Answer> {
    Some(match (method, path) {
        ("GET", "/api/v1/mqtt") => ok(&view(shared, secrets, status)),
        ("POST", "/api/v1/mqtt/password") => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Body {
                password: String,
            }
            let Ok(Body { password }) = serde_json::from_slice::<Body>(body) else {
                return Some(error(400, "send {\"password\": \"…\"} (empty removes it)"));
            };
            let password = Zeroizing::new(password);
            set(shared, secrets, status, &password)
        }
        ("DELETE", "/api/v1/mqtt/password") => set(shared, secrets, status, ""),
        (_, "/api/v1/mqtt" | "/api/v1/mqtt/password") => error(405, "method not allowed"),
        _ => return None,
    })
}

// =============================================================================
// Helpers
// =============================================================================

fn set(shared: &Shared, secrets: &Secrets, status: &Status, password: &str) -> Answer {
    let settings = shared.config().settings.mqtt.clone();
    match secrets.set_password(&settings, password) {
        Ok(()) => {
            if password.is_empty() {
                info!("window: MQTT password removed");
            } else {
                info!("window: MQTT password set for {}", settings.broker());
            }
            client::password_changed();
            ok(&view(shared, secrets, status))
        }
        Err(e @ (PasswordError::TooLong | PasswordError::NoBroker)) => {
            error(400, &capital(&e.to_string()))
        }
        Err(e) => {
            warn!("window: can't store the MQTT password: {e}");
            error(500, &format!("Couldn't store the password: {e}"))
        }
    }
}

fn view(shared: &Shared, secrets: &Secrets, status: &Status) -> Value {
    let settings = shared.config().settings.mqtt.clone();
    let password = match secrets.password_for(&settings) {
        PasswordState::None => "none",
        PasswordState::Set(_) => "set",
        PasswordState::OtherBroker => "other_broker",
    };
    let mut view = json!(status);
    view["password"] = json!(password);
    view
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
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
        content_type: Some("application/json"),
        headers: Vec::new(),
        body: value.to_string().into_bytes(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::Arc;

    use super::super::secrets::tests::temp_dir;
    use super::*;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    fn body(answer: &Answer) -> Value {
        serde_json::from_slice(&answer.body).unwrap()
    }

    #[test]
    fn the_password_is_set_and_only_its_presence_shown() {
        let dir = temp_dir("web");
        let secrets = Secrets::new(Some(dir.clone()));
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let status = Status::OFF;
        let call = |method: &str, path: &str, b: &str| {
            answer_with(&shared, &secrets, &status, method, path, b.as_bytes()).unwrap()
        };
        assert_eq!(body(&call("GET", "/api/v1/mqtt", ""))["password"], "none");
        // No broker yet.
        let refused = call("POST", "/api/v1/mqtt/password", r#"{"password": "pw-123"}"#);
        assert_eq!(refused.status, 400);
        shared
            .config()
            .patch_settings(&json!({"mqtt": {"host": "broker.local", "enabled": true}}))
            .unwrap();
        let set = call("POST", "/api/v1/mqtt/password", r#"{"password": "pw-123"}"#);
        assert_eq!(set.status, 200);
        let shown = String::from_utf8(set.body.clone()).unwrap();
        assert!(!shown.contains("pw-123"));
        assert_eq!(body(&set)["password"], "set");
        assert_eq!(body(&set)["state"], "off");
        // Never in the settings the window reads or the file.
        let settings = serde_json::to_string(&shared.config().settings).unwrap();
        assert!(!settings.contains("pw-123"));
        assert!(!toml::to_string(&*shared.config())
            .unwrap()
            .contains("pw-123"));
        // Another broker: kept, not sent.
        shared
            .config()
            .patch_settings(&json!({"mqtt": {"host": "elsewhere.example"}}))
            .unwrap();
        assert_eq!(
            body(&call("GET", "/api/v1/mqtt", ""))["password"],
            "other_broker"
        );
        assert_eq!(call("DELETE", "/api/v1/mqtt/password", "").status, 200);
        assert_eq!(body(&call("GET", "/api/v1/mqtt", ""))["password"], "none");
        assert_eq!(call("POST", "/api/v1/mqtt/password", "{").status, 400);
        assert_eq!(call("PUT", "/api/v1/mqtt", "").status, 405);
        assert!(answer_with(&shared, &secrets, &status, "GET", "/api/v1/state", b"").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phones_and_tablets_cant_reach_it() {
        assert!(!crate::web::lan::lan_allowed("GET", "/api/v1/mqtt"));
        assert!(!crate::web::lan::lan_allowed(
            "POST",
            "/api/v1/mqtt/password"
        ));
    }
}
