//! The state the page shows, for whoever asks, and the settings.

use std::time::{Instant, SystemTime};

use log::{info, warn};
use serde_json::{json, Value};

use super::answers::{error, keys, ok, parse_body, refusable};
use super::routes::{route, Route};
use super::{Answer, Asker, Incoming, Window};
use crate::web::lan;
use crate::web::limited;
use crate::web::time::rfc3339;

/// The service's version, as the page shows it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The state's `service`: what this service is, and whether it can attach
/// devices.
pub(crate) fn service_json(started: SystemTime) -> Value {
    json!({
        "version": VERSION,
        "usbip": crate::attach_driver::ready(),
        "carries_sound": crate::attach_driver::carries_sound(),
        "carries_microphone": crate::attach_driver::carries_microphone(),
        "system": crate::attach_driver::SYSTEM,
        "started": rfc3339(started),
        "role": crate::role::current().word(),
    })
}

/// The `network` settings of this computer that a request changes, if any.
pub(super) fn network_change(path: &str, body: &[u8], own_id: &str) -> Option<Value> {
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

impl Window {
    /// One of the page's files from the folder the window's files are taken
    /// from, if it's on. Only for this PC: other devices never get here.
    pub(super) fn file_from_folder(&self, request: &Incoming) -> Option<Answer> {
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
    pub(super) fn recent_state_for(&self, asker: &Asker) -> Value {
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
        state["guests"]["may_add"] = json!(self.may_add_phones(role));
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

    pub(super) fn patch_settings(&self, body: &[u8], asker: &Asker) -> Answer {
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
}
