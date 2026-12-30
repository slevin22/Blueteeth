//! Upgrading Blueteeth from the window ([`crate::upgrade`]): what the
//! window's requests start, and the cluster's other servers behind
//! [`Others`].

// =============================================================================
// Imports
// =============================================================================

use std::sync::Arc;

use serde_json::Value;

use super::Shared;
use crate::computers::cluster::Member;
use crate::computers::Computers;
use crate::upgrade::fleet::{Candidate, Others};
use crate::upgrade::{Found, Progress, Upgrades};

// =============================================================================
// Constants
// =============================================================================

/// Upgrades this server; the body is ignored. Other servers of the cluster
/// ask with it too.
pub const PATH: &str = "/api/v1/upgrade";

// =============================================================================
// Types
// =============================================================================

/// The cluster's other computers, over its own links.
struct Cluster(Arc<Computers>);

// =============================================================================
// Helpers
// =============================================================================

/// Why a computer of the cluster can't take part, from what it says of
/// itself; `None` for `status` if it isn't connected.
fn obstacle(status: Option<&Value>) -> Option<String> {
    let Some(status) = status else {
        return Some("It is offline".into());
    };
    let Some(upgrade) = status.get("upgrade") else {
        let version = status["version"].as_str().unwrap_or("an older version");
        return Some(format!(
            "It has Blueteeth {version}, which can't be upgraded from here yet. Upgrade it by hand this once"
        ));
    };
    upgrade["why_not"].as_str().map(str::to_owned)
}

/// Who else is in the cluster, servers and clients, and whether each can take
/// part: `connected` is what those in reach say of themselves.
fn candidates(
    members: impl IntoIterator<Item = Member>,
    own: &str,
    connected: &[(String, String, Arc<Value>)],
    name_of: impl Fn(&str) -> Option<String>,
) -> Vec<Candidate> {
    members
        .into_iter()
        .filter(|m| !m.removed && m.id != own)
        .map(|m| {
            let status = connected.iter().find(|(id, ..)| *id == m.id);
            Candidate {
                name: name_of(&m.id).unwrap_or(m.name),
                client: m.client,
                obstacle: obstacle(status.map(|(_, _, status)| status.as_ref())),
                id: m.id,
            }
        })
        .collect()
}

/// The upgrade's id in an answer to [`PATH`], or why there is none.
fn asked(answer: Result<(u16, Vec<u8>), String>) -> Result<String, String> {
    let (status, body) = answer?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    if let Some(id) = body["upgrade"].as_str().filter(|_| status == 200) {
        return Ok(id.to_owned());
    }
    Err(body["error"].as_str().map_or_else(
        || format!("It answered with an error ({status})"),
        str::to_owned,
    ))
}

impl Others for Cluster {
    fn ask(&self, id: &str) -> Result<String, String> {
        asked(self.0.forward_request(id, "POST", PATH, b"{}"))
    }

    fn look(&self, id: &str) -> Option<Progress> {
        let all = self.0.remote_status();
        let (_, _, status) = all.iter().find(|(from, ..)| from == id)?;
        serde_json::from_value(status["upgrade"]["one"].clone()).ok()
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// This server's upgrades.
    #[must_use]
    pub fn upgrades(&self) -> &Arc<Upgrades> {
        &self.upgrades
    }

    /// The address new versions are looked for at.
    pub(super) fn update_url(&self) -> String {
        let config = self.config();
        let s = &config.settings;
        crate::updates::address(&s.advanced.update_url, &s.general.update_channel).to_owned()
    }

    /// Looks for a newer version and upgrades this server to it, whether or
    /// not the daily check is on. Answers the upgrade's id.
    ///
    /// # Errors
    /// Why it wasn't started.
    pub fn start_upgrade(&self, found: Found) -> Result<String, String> {
        self.upgrades.start(self.update_url(), found)
    }

    /// Has every server and client of the cluster do so, one after the
    /// other, this one last.
    ///
    /// # Errors
    /// Why it wasn't started.
    pub fn start_upgrade_all(&self, found: Found) -> Result<(), String> {
        let hub = &self.computers;
        let own = hub.own_id();
        let members = hub.members().into_values();
        let others = candidates(members, &own, &hub.remote_status(), |id| {
            hub.display_name(id)
        });
        let this = Candidate {
            name: hub
                .display_name(&own)
                .unwrap_or_else(|| "This server".into()),
            id: own,
            client: false,
            obstacle: None,
        };
        self.upgrades.start_all(
            others,
            this,
            Arc::new(Cluster(hub.clone())),
            self.update_url(),
            found,
        )
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn who_cant_take_part_is_told_why() {
        assert_eq!(obstacle(None).unwrap(), "It is offline");
        let old = json!({ "version": "0.7.0" });
        assert!(obstacle(Some(&old)).unwrap().contains("Blueteeth 0.7.0"));
        let cant = json!({ "upgrade": { "why_not": "not from a package" } });
        assert_eq!(obstacle(Some(&cant)).unwrap(), "not from a package");
        let can = json!({ "upgrade": { "why_not": null, "one": null } });
        assert_eq!(obstacle(Some(&can)), None);
    }

    #[test]
    fn clients_take_part_as_clients_and_removed_ones_dont() {
        let member = |id: &str, client, removed| Member {
            id: id.into(),
            name: format!("{id}-PC"),
            slot: None,
            since: 0,
            join: String::new(),
            removed,
            client,
        };
        let members = vec![
            member("me", false, false),
            member("desk", false, false),
            member("couch", true, false),
            member("away", true, false),
            member("gone", false, true),
        ];
        let can = Arc::new(json!({ "upgrade": { "why_not": null } }));
        let connected = [
            ("desk".to_owned(), String::new(), can.clone()),
            ("couch".to_owned(), String::new(), can),
        ];
        let found = candidates(members, "me", &connected, |id| {
            (id == "couch").then(|| "Couch".to_owned())
        });
        let shown: Vec<_> = found
            .iter()
            .map(|c| (c.name.as_str(), c.client, c.obstacle.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                ("desk-PC", false, None),
                ("Couch", true, None),
                ("away-PC", true, Some("It is offline")),
            ]
        );
    }

    #[test]
    fn a_servers_answer_is_its_upgrade_or_why_not() {
        let answer = |status, body: &str| asked(Ok((status, body.as_bytes().to_vec())));
        assert_eq!(answer(200, r#"{"upgrade":"ab"}"#), Ok("ab".into()));
        assert_eq!(answer(200, r#"{"error":"busy"}"#), Err("busy".into()));
        assert_eq!(answer(503, r#"{"error":"busy"}"#), Err("busy".into()));
        assert!(answer(500, "").unwrap_err().contains("500"));
        assert_eq!(asked(Err("gone".into())), Err("gone".into()));
    }
}
