//! Rooms: places that hold nodes, servers, clients and devices
//! (docs/rooms.md). Choosing the node a device connects through is
//! `super::rooms`.
//!
//! - `POST /api/v1/rooms` `{"name"}` adds one (answers `{"id"}`), `PATCH` and
//!   `DELETE /api/v1/rooms/<id>` change (`name`, `pc`) and remove it, and
//!   `POST /api/v1/rooms/order` `{"rooms": [id, ...]}` puts them in order.
//! - `POST /api/v1/rooms/place` `{"server": id, "room": id or null}` puts a
//!   server or client in a room. A node's room is among its settings
//!   (`super::pairing::NodeChange`), a device's home room among its own.
//! - The state has `rooms`, and `room_id` and `room_name` on every node, device
//!   and member ([`add_rooms`]).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::time::Duration;

use log::info;
use serde_json::{json, Value};

use super::pairing::Refused;
use super::plays;
use super::settings::{Config, Room};
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// The most rooms.
pub const MAX_ROOMS: usize = 64;
/// The longest name, in characters.
const MAX_NAME: usize = 64;
/// Rooms are made from the nodes' names this long after the service starts:
/// by then the shared table was read, and in a cluster, the others reached.
const WAIT_ALONE: Duration = Duration::from_secs(5);
/// [`WAIT_ALONE`] in a cluster.
const WAIT_CLUSTER: Duration = Duration::from_secs(60);

// =============================================================================
// Helpers
// =============================================================================

fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

/// The room `body` names: `None` for no room.
///
/// # Errors
/// [`Refused`] 400 if it says neither.
fn room_in(body: &Value) -> Result<Option<&str>, Refused> {
    match body.get("room") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(room)) => Ok(Some(room)),
        _ => Err(refused(400, "room must be a room's id, or null")),
    }
}

fn unknown() -> Refused {
    refused(404, "There's no such room")
}

/// The id of the room made from a node's name: the same on every server, so
/// servers that each make it make one room (FNV-1a, 32 bits).
fn id_from_name(name: &str) -> String {
    let hash = name.to_lowercase().bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    format!("{hash:08x}")
}

fn checked_name(config: &Config, id: Option<&str>, name: &str) -> Result<String, Refused> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(refused(
            400,
            format!("A room's name has 1 to {MAX_NAME} characters"),
        ));
    }
    let same = |(other, room): (&String, &Room)| {
        Some(other.as_str()) != id && room.name.to_lowercase() == name.to_lowercase()
    };
    if config.rooms.iter().any(same) {
        return Err(refused(
            409,
            format!("There's already a room called {name}"),
        ));
    }
    Ok(name.to_owned())
}

fn next_order(config: &Config) -> u16 {
    let last = config.rooms.values().map(|r| r.order).max();
    last.map_or(0, |o| o.saturating_add(1))
}

impl Config {
    /// The rooms in order, with their ids.
    #[must_use]
    pub fn rooms_in_order(&self) -> Vec<(&str, &Room)> {
        let mut rooms: Vec<(&str, &Room)> =
            self.rooms.iter().map(|(id, r)| (id.as_str(), r)).collect();
        rooms.sort_by_key(|(id, r)| (r.order, r.name.to_lowercase(), *id));
        rooms
    }

    /// `room` if there is such a room.
    fn real_room<'a>(&self, room: Option<&'a str>) -> Option<&'a str> {
        room.filter(|id| self.rooms.contains_key(*id))
    }

    /// The room node `serial` was put in.
    #[must_use]
    pub fn node_room(&self, serial: &str) -> Option<&str> {
        self.real_room(self.nodes.get(serial)?.room.as_deref())
    }

    /// The room server or client `id` is in.
    #[must_use]
    pub fn server_room(&self, id: &str) -> Option<&str> {
        self.real_room(self.server_rooms.get(id).map(String::as_str))
    }

    /// The room's PC: the one chosen, while it's in the room, else the only
    /// one there. `None` with several and none chosen.
    #[must_use]
    pub fn room_pc(&self, room: &str) -> Option<&str> {
        let chosen = self.rooms.get(room)?.pc.as_str();
        let mut there = self
            .server_rooms
            .iter()
            .filter(|(_, r)| r.as_str() == room)
            .map(|(id, _)| id.as_str());
        if !chosen.is_empty() && self.server_room(chosen) == Some(room) {
            return Some(chosen);
        }
        there.next().filter(|_| there.next().is_none())
    }

    /// Removes a room; what was in it is in none then.
    fn drop_room(&mut self, id: &str) -> bool {
        if self.rooms.remove(id).is_none() {
            return false;
        }
        let serials: Vec<String> = self.nodes.keys().cloned().collect();
        for serial in serials {
            if self.nodes[&serial].room.as_deref() == Some(id) {
                self.set_node_room(&serial, None);
            }
        }
        for device in self.devices.values_mut().chain(self.forgotten.values_mut()) {
            if device.room.as_deref() == Some(id) {
                device.room = None;
            }
        }
        self.server_rooms.retain(|_, room| room != id);
        true
    }

    /// Once: a room for each node's name, with the nodes of that name in it.
    /// Not for a node called what one of `pcs` is: that is a PC's own
    /// adapter, and goes by the room the PC is in.
    fn make_rooms(&mut self, pcs: &[String]) {
        self.rooms_made = true;
        let named: Vec<(String, String)> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.room.is_none())
            .filter_map(|(serial, n)| Some((serial.clone(), n.name.clone()?)))
            .filter(|(_, name)| !pcs.iter().any(|pc| pc.eq_ignore_ascii_case(name)))
            .collect();
        for (serial, name) in named {
            let id = id_from_name(&name);
            if !self.rooms.contains_key(&id) {
                if self.rooms.len() >= MAX_ROOMS {
                    return;
                }
                let order = next_order(self);
                let room = Room {
                    name,
                    order,
                    pc: String::new(),
                };
                self.rooms.insert(id.clone(), room);
            }
            self.set_node_room(&serial, Some(&id));
        }
    }
}

/// Adds the rooms to the window's `state`, and which room each node, device
/// and member is in: a connected device in its node's, one asleep in its
/// home room. A PC's own adapter with no room is in the PC's.
pub fn add_rooms(state: &mut Value, config: &Config) {
    let own_id = state["computers"]["cluster"]["members"]
        .as_array()
        .and_then(|all| all.iter().find(|m| m["this"] == true))
        .and_then(|m| m["id"].as_str())
        .unwrap_or_default()
        .to_owned();
    state["rooms"] = config
        .rooms_in_order()
        .into_iter()
        .map(|(id, room)| {
            json!({ "id": id, "name": room.name, "pc": config.room_pc(id), "pc_chosen": room.pc })
        })
        .collect();
    let put = |entry: &mut Value, room: Option<&str>| {
        entry["room_id"] = json!(room);
        entry["room_name"] = json!(room.and_then(|id| config.rooms.get(id)).map(|r| &r.name));
    };
    let each = |list: &mut Value, room_of: &dyn Fn(&Value) -> Option<String>| {
        for entry in list.as_array_mut().into_iter().flatten() {
            let room = room_of(entry);
            put(entry, room.as_deref());
        }
    };
    each(&mut state["computers"]["cluster"]["members"], &|m| {
        config.server_room(m["id"].as_str()?).map(str::to_owned)
    });
    each(&mut state["nodes"], &|n| {
        let chosen = config.node_room(n["serial"].as_str()?);
        let software = n["board"]["software"] == true;
        let holder = n["held_by"]["id"].as_str().unwrap_or(&own_id);
        chosen
            .or_else(|| config.server_room(holder).filter(|_| software))
            .map(str::to_owned)
    });
    let rooms: BTreeMap<String, String> = state["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["serial"].as_str()?.into(), n["room_id"].as_str()?.into())))
        .collect();
    each(&mut state["devices"], &|d| {
        if d["connected"] == true {
            // Through a link from another server: the node there.
            let node = d["via"]["node"].as_str().or(d["node"].as_str())?;
            return rooms.get(node).cloned();
        }
        let home = config.devices.get(d["address"].as_str()?)?.room.as_deref();
        config.real_room(home).map(str::to_owned)
    });
}

// =============================================================================
// Public API: the window
// =============================================================================

impl Shared {
    /// Makes rooms from the nodes' names, the first time a version with
    /// rooms runs, `running` since the service started. Whether that's
    /// settled, now or before.
    pub fn make_rooms(&self, running: Duration) -> bool {
        if self.config().rooms_made {
            return true;
        }
        let own = self.computers().own_id();
        let members = self.computers().members();
        let clustered = members.values().any(|m| !m.removed && m.id != own);
        // Another server may have made them already, and since renamed some.
        let wait = if clustered { WAIT_CLUSTER } else { WAIT_ALONE };
        if running < wait || self.computers().sharing().adopting() {
            return false;
        }
        let mut pcs: Vec<String> = members.values().map(|m| m.name.clone()).collect();
        pcs.push(crate::computers::host_name());
        self.edit_settings_anyway(|c| {
            if !c.rooms_made {
                c.make_rooms(&pcs);
            }
        });
        info!("rooms: {} from the nodes' names", self.config().rooms.len());
        self.presentation_changed();
        true
    }

    /// `POST /api/v1/rooms`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for the name, 409 if it's taken or there are
    /// [`MAX_ROOMS`], 500 if it can't be saved.
    pub fn add_room(&self, body: &Value) -> Result<Value, Refused> {
        let (name, order) = {
            let config = self.config();
            if config.rooms.len() >= MAX_ROOMS {
                return Err(refused(409, format!("There can be {MAX_ROOMS} rooms")));
            }
            let name = body["name"].as_str().unwrap_or_default();
            (checked_name(&config, None, name)?, next_order(&config))
        };
        let id = super::quick::new_id()?;
        let room = Room {
            name,
            order,
            pc: String::new(),
        };
        self.edit_settings(|c| {
            c.rooms.insert(id.clone(), room);
            Ok(())
        })?;
        info!("window: room {id} added");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/rooms/<id>`: `name`, and `pc` (a server or client in
    /// it, or empty).
    ///
    /// # Errors
    /// [`Refused`]: 404, 409 for a PC that isn't in it, or as
    /// [`Self::add_room`].
    pub fn patch_room(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        let next = {
            let config = self.config();
            let mut room = config.rooms.get(id).cloned().ok_or_else(unknown)?;
            if let Some(name) = body["name"].as_str() {
                room.name = checked_name(&config, Some(id), name)?;
            }
            if let Some(pc) = body["pc"].as_str() {
                if !pc.is_empty() && config.server_room(pc) != Some(id) {
                    return Err(refused(409, "That PC isn't in this room"));
                }
                pc.clone_into(&mut room.pc);
            }
            room
        };
        self.edit_settings(|c| {
            c.rooms.insert(id.to_owned(), next);
            Ok(())
        })?;
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/rooms/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_room(&self, id: &str) -> Result<Value, Refused> {
        if !self.edit_settings(|c| Ok(c.drop_room(id)))?.value {
            return Err(unknown());
        }
        info!("window: room {id} removed");
        self.presentation_changed();
        Ok(json!({}))
    }

    /// `POST /api/v1/rooms/order`. Rooms it doesn't name come last.
    ///
    /// # Errors
    /// [`Refused`]: 400 without a list, or 500 if it can't be saved.
    pub fn order_rooms(&self, body: &Value) -> Result<Value, Refused> {
        let wanted: Vec<&str> = body["rooms"]
            .as_array()
            .ok_or_else(|| refused(400, "send {\"rooms\": [id, ...]}"))?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        self.edit_settings(|c| {
            for (id, room) in &mut c.rooms {
                let at = wanted.iter().position(|w| w == id);
                room.order = u16::try_from(at.unwrap_or(wanted.len())).unwrap_or(u16::MAX);
            }
            Ok(())
        })?;
        self.presentation_changed();
        Ok(json!({}))
    }

    /// `POST /api/v1/rooms/place`: puts a server or client (`server`) or a
    /// node (`node`) in a room, or in none.
    ///
    /// # Errors
    /// [`Refused`]: 404 if there's no such server, node or room, or 500 if
    /// it can't be saved.
    pub fn place_in_room(&self, body: &Value) -> Result<Value, Refused> {
        if let Some(node) = body["node"].as_str() {
            return self.place_node(node, body);
        }
        let server = body["server"].as_str().unwrap_or_default();
        let room = room_in(body)?;
        let known = server == self.computers().own_id()
            || self
                .computers()
                .members()
                .get(server)
                .is_some_and(|m| !m.removed);
        if !known {
            return Err(refused(404, "That PC isn't in the cluster"));
        }
        if room.is_some_and(|r| !self.config().rooms.contains_key(r)) {
            return Err(unknown());
        }
        self.edit_settings(|c| {
            match room {
                Some(room) => c.server_rooms.insert(server.to_owned(), room.to_owned()),
                None => c.server_rooms.remove(server),
            };
            Ok(())
        })?;
        self.presentation_changed();
        Ok(json!({}))
    }

    /// Puts node `serial` in the room `body` says. The cluster shares the
    /// setting, so it doesn't matter which server holds the node.
    fn place_node(&self, serial: &str, body: &Value) -> Result<Value, Refused> {
        let room = room_in(body)?;
        // One held by another server, or known only from the cluster, too.
        let known = plays::list(&self.state_now()["nodes"])
            .iter()
            .any(|n| n["serial"] == serial);
        if !known || crate::computers::is_computer_id(serial) {
            return Err(refused(404, "There's no such node"));
        }
        if room.is_some_and(|r| !self.config().rooms.contains_key(r)) {
            return Err(unknown());
        }
        self.edit_settings(|c| {
            c.set_node_room(serial, room);
            Ok(())
        })?;
        self.presentation_changed();
        Ok(json!({}))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const DESK: &str = "RC00000000000001";
    const DEN: &str = "RC00000000000002";

    fn config() -> Config {
        let mut c = Config::default();
        c.set_node_name("N1", Some("Living room"));
        c.set_node_name("N2", Some("living room"));
        c.set_node_name("N3", Some("Den"));
        c.set_node_name("N4", Some("DESK-PC"));
        c.make_rooms(&["desk-pc".into()]);
        c
    }

    #[test]
    fn node_names_become_rooms_alike_on_every_server() {
        let c = config();
        assert_eq!(c.rooms.len(), 2);
        assert_eq!(c.node_room("N1"), c.node_room("N2"));
        assert_ne!(c.node_room("N1"), c.node_room("N3"));
        assert_eq!(c.node_room("N4"), None, "a PC's own adapter");
        assert_eq!(c.node_name("N1").as_deref(), Some("Living room"), "kept");
        assert_eq!(c, config());
    }

    #[test]
    fn placing_a_node_changes_its_room_and_nothing_else() {
        use crate::web::{logs::LogRing, model::Link};
        let shared = Shared::new(config(), None, std::sync::Arc::new(LogRing::default()));
        shared.model().node_found("N1", Link::Usb);
        let den = shared.config().node_room("N3").unwrap().to_owned();
        let before = shared.config().nodes["N1"].clone();
        let place = |node: &str, room: Value| {
            shared.place_in_room(&json!({"node": node, "room": room, "name": "Hall"}))
        };
        place("N1", json!(den)).unwrap();
        let mut after = shared.config().nodes["N1"].clone();
        assert_eq!(after.room.as_deref(), Some(den.as_str()));
        after.room.clone_from(&before.room);
        assert_eq!(after, before);
        place("N1", Value::Null).unwrap();
        assert_eq!(shared.config().node_room("N1"), None);
        assert_eq!(place("GONE", Value::Null).unwrap_err().status, 404);
        assert_eq!(place("N1", json!("0000beef")).unwrap_err().status, 404);
        assert_eq!(place("N1", json!(5)).unwrap_err().status, 400);
    }

    #[test]
    fn a_rooms_pc_is_the_chosen_one_or_the_only_one_there() {
        let mut c = config();
        let den = c.node_room("N3").map(str::to_owned).unwrap_or_default();
        assert_eq!(c.room_pc(&den), None);
        c.server_rooms.insert(DESK.into(), den.clone());
        assert_eq!(c.room_pc(&den), Some(DESK));
        c.server_rooms.insert(DEN.into(), den.clone());
        assert_eq!(c.room_pc(&den), None, "two, none chosen");
        if let Some(room) = c.rooms.get_mut(&den) {
            room.pc = DEN.into();
        }
        assert_eq!(c.room_pc(&den), Some(DEN));
        c.server_rooms.remove(DEN);
        assert_eq!(c.room_pc(&den), Some(DESK), "the chosen one left");
        assert!(c.drop_room(&den));
        assert_eq!((c.node_room("N3"), c.server_room(DESK)), (None, None));
    }

    #[test]
    fn everything_in_the_state_says_its_room() {
        let mut c = config();
        let den = c.node_room("N3").map(str::to_owned).unwrap_or_default();
        c.server_rooms.insert(DESK.into(), den.clone());
        c.devices.entry("AA".into()).or_default().room = Some(den.clone());
        c.devices.entry("BB".into()).or_default().room = Some("gone".into());
        let mut state = json!({
            "computers": {"cluster": {"members": [{"id": DESK, "this": true}]}},
            "nodes": [{"serial": "N1"}, {"serial": "N3"},
                      {"serial": "N4", "board": {"software": true}}],
            "devices": [{"address": "AA", "connected": false},
                        {"address": "BB", "connected": false},
                        {"address": "AA", "connected": true, "node": "N1"}],
        });
        add_rooms(&mut state, &c);
        assert_eq!(state["nodes"][0]["room_name"], "Living room");
        assert_eq!(state["nodes"][2]["room_name"], "Den", "the PC's room");
        assert_eq!(state["devices"][0]["room_name"], "Den", "asleep: home");
        assert_eq!(
            state["devices"][1]["room_id"],
            Value::Null,
            "a removed room"
        );
        assert_eq!(state["devices"][2]["room_name"], "Living room");
        assert_eq!(state["computers"]["cluster"]["members"][0]["room_id"], den);
        assert_eq!(state["rooms"][1]["pc"], DESK);
    }
}
