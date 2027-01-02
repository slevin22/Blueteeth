//! Requests that go to another server of the cluster, or come from one or a
//! client (docs/clustering.md).

use std::time::Instant;

use log::{info, warn};
use serde_json::{json, Value};

use super::answers::{error, Reply};
use super::routes::{
    about_logs, is_answer, is_identify_device, passed_on_about, query_param, route, About, Route,
    CODE_CHECK,
};
use super::sign_in::MAX_CODE;
use super::{Answer, Asker, Incoming, Window, MAX_BODY};
use crate::web::lan::CodeCheck;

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

impl Window {
    /// Runs a request a client passed on: only what its own window does with
    /// devices and questions of other servers ([`client_may_ask`]). It
    /// manages nothing here, and isn't told what is typed.
    pub(super) fn forwarded_by_client(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
    ) -> (u16, Vec<u8>) {
        match route(method, path) {
            Route::IdentifyDevice(_)
            | Route::AnswerAutomation(_)
            | Route::Signal(Some(_))
            | Route::Inputs(_)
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
    pub(super) fn forwarded(&self, method: &str, path: &str, body: Vec<u8>) -> (u16, Vec<u8>) {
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
        // How well this server's nodes hear a device, and whether the ones
        // that play here have input.
        let signal = matches!(
            route(method, path),
            Route::Signal(Some(_)) | Route::Inputs(_)
        );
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
    pub(super) fn found(&self) -> crate::upgrade::Found {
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
    pub(super) fn code_elsewhere(&self, typed: &str) -> CodeCheck {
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
    pub(super) fn holder_elsewhere(&self, route: &Route) -> Option<String> {
        match passed_on_about(route)? {
            About::Node(serial) => self.shared.node_elsewhere(serial),
            About::Link => None,
            About::Played(address) => self.shared.played_elsewhere(address),
        }
    }

    /// The log, log files or diagnostics of another server, asked for with
    /// `server=<id>`: it's asked, and answers as it does in its own window.
    /// `None` if `request` is about this one.
    pub(super) fn other_servers_log(&self, request: &Incoming) -> Option<Answer> {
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
                    // The software nodes' logs came after 1.0.0.
                    let needs = if path.starts_with("/api/v1/logs/nodes") {
                        "a Blueteeth later than 1.0.0"
                    } else {
                        "Blueteeth 0.9.2 or later"
                    };
                    error(409, &format!("{name} needs {needs} for this"))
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
}
