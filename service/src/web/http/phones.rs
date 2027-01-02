//! Guests who play from a phone ([`crate::web::guests`]).

use std::time::Instant;

use serde_json::json;

use super::answers::{error, ok, optional_body, refusable};
use super::checks::header;
use super::routes::path_of;
use super::{Answer, Asker, Incoming, Window};
use crate::web::guests;
use crate::web::lan;

impl Window {
    /// What a guest's phone asks ([`crate::web::guests`]): its code or key is in
    /// the body, and it's nobody signed in.
    pub(super) fn guest(&self, request: &Incoming) -> Answer {
        #[derive(serde::Deserialize)]
        struct Join {
            code: String,
            #[serde(default)]
            name: String,
        }
        #[derive(serde::Deserialize)]
        struct Place {
            key: String,
            place: Option<String>,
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
                let said = joined.map(|j| {
                    json!({
                        "key": j.key,
                        "choose": j.allows.choose,
                        "remote": j.allows.remote.is_some(),
                    })
                });
                refusable(said, 200)
            }),
            guests::PLACE => serde_json::from_slice(body).map(|asked: Place| {
                refusable(guests.place(&asked.key, asked.place.as_deref()), 200)
            }),
            _ => serde_json::from_slice(body).map(|leave: Leave| {
                guests.leave(&leave.key);
                self.shared.state_changed();
                ok(&json!({}))
            }),
        };
        answer.unwrap_or_else(|_| error(400, "not understood"))
    }

    /// Whether somebody with `role` may invite phones: an admin, and an
    /// operator if the settings say so.
    pub(super) fn may_add_phones(&self, role: lan::Role) -> bool {
        let operators = || self.shared.config().settings.network.operators_add_phones;
        role == lan::Role::Admin || (role == lan::Role::Operator && operators())
    }

    /// `/api/v1/guests/…`: inviting guests and sending them away. Who may is
    /// checked before ([`lan::role_allows`]).
    pub(super) fn guests_answer(&self, request: &Incoming, asker: &Asker) -> Option<Answer> {
        let rest = path_of(&request.url).strip_prefix("/api/v1/guests/")?;
        let guests = self.shared.guests();
        Some(match (request.method.as_str(), rest) {
            ("POST", "invite") => {
                let Ok(allows) = optional_body::<guests::Allows>(&request.body) else {
                    return Some(error(400, "not understood"));
                };
                let role = self.role(asker);
                if !self.may_add_phones(role) {
                    return Some(error(403, "Only an admin can add phones"));
                }
                if allows.more() && role != lan::Role::Admin {
                    return Some(error(
                        403,
                        "Only an admin can let guests choose where they play",
                    ));
                }
                if !self.lan.status().running {
                    return Some(error(
                        409,
                        "This window isn't open to phones. Turn it on under Network, Access.",
                    ));
                }
                // The page shows a remote without asking for a name.
                let kind = allows.remote.as_ref().map_or("", |_| "tv.");
                let invite = guests.invite(allows, Instant::now()).map(|(code, id)| {
                    let links = self.lan.guest_links(&format!("{kind}{code}")).into_iter();
                    let links = links.map(|(url, qr)| json!({ "url": url, "qr": qr }));
                    json!({ "id": id, "links": links.collect::<Vec<_>>() })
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
}
