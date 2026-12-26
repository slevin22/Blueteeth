//! Names the owner gives servers (docs/clustering.md, "Server names").
//!
//! A server's own name is its host name, which the other servers use to find
//! it (its link tries its last address, then its name by DNS, then
//! `<name>.local`). A name the owner gives it is only for people: it is kept
//! apart in the shared item `server_names/<id>` (a JSON string), and shown
//! wherever a server's name is shown. It never replaces the host name:
//! `Inner::name`, `Peer::name` and the member item's `name` stay what the
//! computer calls itself, and the window gets the host name next to the given
//! one (`host_name`).
//!
//! Any server can set the name of any member, also one that is offline: the
//! item travels to it when its link is back, like every shared item. Giving
//! an empty name deletes the item, so the host name shows again. Servers
//! before this one keep the item and pass it on without using it.
//!
//! A server also keeps its own given name in `computers.json`, so one given
//! before it joined a cluster (which drops the server's own items) is given
//! again to the cluster once it has caught up ([`Computers::keep_own_name`]).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;

use log::info;
use serde_json::{json, Value};

use super::{is_computer_id, Computers};

// =============================================================================
// Constants
// =============================================================================

/// Where the given names are in the shared table: `server_names/<id>`.
pub const SERVER_NAMES: &str = "server_names/";
/// The most characters a given name has.
pub const MAX_NAME_CHARS: usize = 64;

// =============================================================================
// Helpers
// =============================================================================

/// Whether `c` can't be seen as a character (or would forge a line break):
/// control characters, other white space than a plain space, and the zero
/// width, joining and direction marks.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}'
            | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}')
}

/// A name fit to give a server: `text` trimmed, 1 to [`MAX_NAME_CHARS`]
/// characters, none of them control or invisible. An empty one is
/// allowed here and means "back to the host name".
///
/// # Errors
/// What is wrong with it, for the window.
pub fn check_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "A server's name is at most {MAX_NAME_CHARS} characters"
        ));
    }
    if name.chars().any(is_invisible) {
        return Err("A server's name can't have control or invisible characters".into());
    }
    Ok(name.to_owned())
}

/// The name in an item's value: a string that is fit to show.
fn name_of_value(value: &Value) -> Option<String> {
    let name = check_name(value.as_str()?).ok()?;
    (!name.is_empty()).then_some(name)
}

// =============================================================================
// Public API
// =============================================================================

impl Computers {
    /// The names the owner gave servers, by server id.
    #[must_use]
    pub fn server_names(&self) -> BTreeMap<String, String> {
        self.sharing
            .under(SERVER_NAMES)
            .into_iter()
            .filter(|(id, _)| is_computer_id(id))
            .filter_map(|(id, value)| Some((id, name_of_value(&value)?)))
            .collect()
    }

    /// The name the owner gave server `id`, if any.
    #[must_use]
    pub fn given_name(&self, id: &str) -> Option<String> {
        name_of_value(&self.sharing.get(&format!("{SERVER_NAMES}{id}"))?)
    }

    /// Gives server `id` (this one or another member, online or not) the
    /// name `text`; an empty one goes back to its host name. The name
    /// shown for it now.
    ///
    /// # Errors
    /// Why not, for the window: no such server, a name that isn't fit
    /// ([`check_name`]), or one another server has.
    pub fn set_server_name(&self, id: &str, text: &str) -> Result<String, String> {
        let name = check_name(text)?;
        let own = self.own_id();
        let members = self.members();
        let member = members.get(id).filter(|m| !m.removed);
        if id != own && member.is_none() {
            return Err("No such server".into());
        }
        if !self.sharing.started() {
            return Err("Sharing hasn't started".into());
        }
        if self.sharing.adopting() {
            return Err(
                "This PC is still taking the cluster's settings; try again in a moment".into(),
            );
        }
        let host = member.map_or_else(|| self.inner().name.clone(), |m| m.name.clone());
        if !name.is_empty() {
            let names = self.server_names();
            let clash = members
                .values()
                .filter(|m| !m.removed && m.id != id)
                .any(|m| {
                    let shown = names.get(&m.id).unwrap_or(&m.name);
                    shown.eq_ignore_ascii_case(&name)
                });
            if clash {
                return Err(format!("Another server is called {name} already"));
            }
        }
        let key = format!("{SERVER_NAMES}{id}");
        self.publish(&key, (!name.is_empty()).then(|| json!(name)));
        if id == own {
            self.remember_own_name((!name.is_empty()).then_some(name.clone()));
        }
        info!(
            "computers: {host} ({id}) is now shown as {}",
            if name.is_empty() { &host } else { &name }
        );
        self.bump();
        Ok(if name.is_empty() { host } else { name })
    }

    /// The name to show for server `id`: the one the owner gave it, else its
    /// host name as the cluster or the link knows it. `None` for a server
    /// this one knows nothing of.
    #[must_use]
    pub fn display_name(&self, id: &str) -> Option<String> {
        if let Some(given) = self.given_name(id) {
            return Some(given);
        }
        if let Some(member) = self.current_member(id) {
            return Some(member.name);
        }
        if id == self.own_id() {
            return Some(self.inner().name.clone());
        }
        self.name_of(id)
    }

    /// This server's own given name, as it keeps it for itself.
    fn remember_own_name(&self, name: Option<String>) {
        let mut inner = self.inner();
        if inner.given == name {
            return;
        }
        inner.given = name;
        let list = inner.list();
        drop(inner);
        self.save(list);
    }

    /// Keeps the name given to this server and the table's the same, once a
    /// second: a name the table has (given from here or another server, or
    /// reset there) is the one this server keeps; one only this server has,
    /// given before it joined, is given again to the cluster.
    pub(crate) fn keep_own_name(&self) {
        let key = format!("{SERVER_NAMES}{}", self.own_id());
        let kept = self.inner().given.clone();
        match (self.sharing.get(&key), kept) {
            (Some(value), kept) => {
                let shared = name_of_value(&value);
                if shared != kept {
                    self.remember_own_name(shared);
                }
            }
            (None, Some(kept)) if self.sharing.is_deleted(&key) => {
                info!("computers: this PC's name {kept} was reset on another server");
                self.remember_own_name(None);
            }
            (None, Some(kept)) => self.publish(&key, Some(json!(kept))),
            (None, None) => {}
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
pub(super) mod tests {
    use super::*;
    use crate::computers::dial_order;
    use crate::computers::sharing::{SettingsIo, Sharing};
    use crate::tunnel::message::Message;
    use std::sync::Arc;
    use std::time::Instant;

    pub(in crate::computers) const ME: &str = "RC000000000000AA";
    pub(in crate::computers) const OTHER: &str = "RC000000000000BB";

    struct NoStore;

    impl SettingsIo for NoStore {
        fn read(&self) -> crate::web::settings::Config {
            crate::web::settings::Config::default()
        }
        fn write(&self, _: &crate::web::settings::Config, _: crate::web::settings::Config) -> bool {
            true
        }
    }

    /// A server with this id and host name, sharing in memory.
    fn hub(id: &str, host: &str) -> Arc<Computers> {
        let hub = Arc::new(Computers::default());
        hub.inner().id = id.into();
        hub.inner().name = host.into();
        hub.sharing.start(id, None, Box::new(NoStore), None);
        hub
    }

    /// Two servers' tables brought level, as a link does.
    fn link(a: &Computers, b: &Computers) {
        fn deliver(from: (&str, &Sharing), to: (&str, &Sharing), parts: Vec<Message>) {
            let mut back = Vec::new();
            for part in &parts {
                back.extend(to.1.receive(from.0, false, part).replies);
            }
            if !back.is_empty() {
                deliver(to, from, back);
            }
        }
        deliver(
            (ME, &a.sharing),
            (OTHER, &b.sharing),
            a.sharing.greeting(OTHER),
        );
        deliver(
            (OTHER, &b.sharing),
            (ME, &a.sharing),
            b.sharing.greeting(ME),
        );
    }

    /// `ME`, in a cluster with `OTHER`, joined to it as `DESK-PC` at an address.
    pub(in crate::computers) fn cluster_of_two() -> Arc<Computers> {
        let hub = hub(ME, "GAMING-PC");
        hub.admit(ME, "GAMING-PC");
        hub.admit(OTHER, "DESK-PC");
        let peer = Computers::new_peer("DESK-PC".into(), "192.168.1.23:47130".parse().unwrap());
        hub.inner().joined.insert(OTHER.into(), peer);
        hub
    }

    #[test]
    fn names_are_trimmed_and_limited_and_have_nothing_invisible() {
        assert_eq!(check_name("  DESK-PC  ").unwrap(), "DESK-PC");
        assert_eq!(check_name("").unwrap(), "", "empty: back to the host name");
        assert_eq!(check_name("   ").unwrap(), "");
        assert_eq!(
            check_name("Wohnzimmer-Büro ★").unwrap(),
            "Wohnzimmer-Büro ★"
        );
        assert_eq!(check_name(&"é".repeat(64)).unwrap().chars().count(), 64);
        assert!(check_name(&"é".repeat(65)).is_err());
        for bad in [
            "Desk\u{7}PC",
            "Desk\nPC",
            "Desk\tPC",
            "Desk\u{200B}PC",
            "Desk\u{202E}PC",
            "Desk\u{00A0}PC",
            "Desk\u{FEFF}",
            "Desk\u{2028}PC",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_given_name_is_shown_but_the_network_name_still_finds_the_server() {
        let hub = cluster_of_two();
        let before = hub.dial(OTHER).unwrap();
        let order_before = dial_order(before.last, before.host.as_deref(), &before.name);
        assert_eq!(hub.set_server_name(OTHER, "  Den PC ").unwrap(), "Den PC");

        // Shown everywhere a name is shown...
        assert_eq!(hub.given_name(OTHER).as_deref(), Some("Den PC"));
        assert_eq!(hub.display_name(OTHER).as_deref(), Some("Den PC"));
        assert_eq!(hub.name_of(OTHER).as_deref(), Some("Den PC"));
        let json = hub.json(&|_| false, 47130, Instant::now());
        assert_eq!(json["joined"][0]["name"], "Den PC");
        assert_eq!(json["joined"][0]["host_name"], "DESK-PC");
        let cluster = hub.cluster_json(Instant::now());
        let member = cluster["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == OTHER)
            .unwrap();
        assert_eq!(
            (&member["name"], &member["host_name"]),
            (&json!("Den PC"), &json!("DESK-PC"))
        );

        // ...but the member item, the link and the order its addresses are
        // tried in keep the host name.
        assert_eq!(hub.members()[OTHER].name, "DESK-PC");
        let after = hub.dial(OTHER).unwrap();
        assert_eq!(after.name, "DESK-PC");
        let order = dial_order(after.last, after.host.as_deref(), &after.name);
        assert_eq!(order, order_before);
        assert!(order.contains(&"DESK-PC:47130".to_owned()), "{order:?}");
        assert!(
            order.contains(&"DESK-PC.local:47130".to_owned()),
            "{order:?}"
        );
        assert!(order.iter().all(|a| !a.contains("Den")), "{order:?}");

        // Empty: back to the host name, the item deleted.
        assert_eq!(hub.set_server_name(OTHER, "").unwrap(), "DESK-PC");
        assert_eq!(hub.display_name(OTHER).as_deref(), Some("DESK-PC"));
        assert!(hub.sharing.is_deleted(&format!("{SERVER_NAMES}{OTHER}")));
    }

    #[test]
    fn this_servers_name_is_given_apart_from_its_host_name() {
        let hub = cluster_of_two();
        hub.set_server_name(ME, "Hall").unwrap();
        assert_eq!(hub.this_shown(), "Hall");
        assert_eq!(hub.this().1, "GAMING-PC", "what others find it by");
        let json = hub.json(&|_| false, 47130, Instant::now());
        assert_eq!(json["this"]["name"], "Hall");
        assert_eq!(json["this"]["host_name"], "GAMING-PC");
        assert_eq!(
            hub.inner().given.as_deref(),
            Some("Hall"),
            "kept for itself"
        );
    }

    #[test]
    fn names_that_are_unfit_taken_or_for_no_server_are_refused() {
        let hub = cluster_of_two();
        assert!(hub.set_server_name(OTHER, &"x".repeat(65)).is_err());
        assert!(hub.set_server_name(OTHER, "Desk\u{200B}").is_err());
        assert!(hub.set_server_name(OTHER, "Desk\u{7}").is_err());
        assert_eq!(
            hub.set_server_name("RC00000000000099", "Den"),
            Err("No such server".into())
        );
        // Another server's host name, or its given one, is taken.
        assert!(hub.set_server_name(ME, "desk-pc").is_err());
        hub.set_server_name(OTHER, "Den").unwrap();
        assert!(hub.set_server_name(ME, "DEN").is_err());
        assert!(hub.set_server_name(ME, "Den 2").is_ok());
        // A name of its own again is no clash.
        assert!(hub.set_server_name(OTHER, "Den").is_ok());
    }

    #[test]
    fn a_server_that_is_offline_takes_its_new_name_when_its_link_is_back() {
        let (a, b) = (cluster_of_two(), hub(OTHER, "DESK-PC"));
        link(&a, &b);
        // Renamed from A while B is off (no link at all); an empty name
        // later goes back to the host name.
        a.set_server_name(OTHER, "Den").unwrap();
        assert_eq!(b.given_name(OTHER), None, "B hasn't heard");
        link(&a, &b);
        assert_eq!(b.given_name(OTHER).as_deref(), Some("Den"));
        b.keep_own_name();
        assert_eq!(b.this_shown(), "Den");
        assert_eq!(b.this().1, "DESK-PC");
        assert_eq!(b.inner().given.as_deref(), Some("Den"));

        a.set_server_name(OTHER, "").unwrap();
        link(&a, &b);
        b.keep_own_name();
        assert_eq!(b.this_shown(), "DESK-PC");
        assert_eq!(b.inner().given, None);
    }

    #[test]
    fn a_name_given_before_joining_is_given_again_to_the_cluster() {
        let (a, b) = (cluster_of_two(), hub(OTHER, "DESK-PC"));
        b.set_server_name(OTHER, "Den").unwrap();
        // Joining takes the cluster's items and drops its own.
        b.sharing.join_cluster();
        assert_eq!(b.given_name(OTHER), None);
        link(&a, &b);
        b.keep_own_name();
        assert_eq!(b.given_name(OTHER).as_deref(), Some("Den"));
        link(&a, &b);
        assert_eq!(a.given_name(OTHER).as_deref(), Some("Den"));
    }
}
