//! Rooms: places that hold nodes, servers, clients, devices and other rooms
//! (docs/rooms.md). Choosing the node a device connects through is
//! `super::rooms`.
//!
//! - `POST /api/v1/rooms` `{"name"}` adds one (answers `{"id"}`), `PATCH` and
//!   `DELETE /api/v1/rooms/<id>` change (`name`, `pc`, `inside`: the room it is
//!   in, or null) and remove it, and
//!   `POST /api/v1/rooms/order` `{"rooms": [id, ...]}` puts them in order.
//! - `POST /api/v1/rooms/place` `{"server": id, "room": id or null}` puts a
//!   server or client in a room. A node's room is among its settings
//!   (`super::pairing::NodeChange`), a device's home room among its own.
//! - The state has `rooms`, and `room_id` and `room_name` on every node, device
//!   and member ([`add_rooms`]). Each node also has `solo`, whether it is
//!   soloing, and `bluetooth_set`, its own Bluetooth setting.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::time::Duration;

use log::info;
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::plays;
use super::settings::{Config, Room};
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// The most rooms.
pub const MAX_ROOMS: usize = 64;
/// The most rooms one in the other, such as House, Upstairs and Bedroom.
const MAX_LEVELS: usize = 3;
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
    /// The rooms in order, with their ids: each before those in it.
    #[must_use]
    pub fn rooms_in_order(&self) -> Vec<(&str, &Room)> {
        let mut rooms: Vec<(&str, &Room)> =
            self.rooms.iter().map(|(id, r)| (id.as_str(), r)).collect();
        rooms.sort_by_key(|(id, r)| (r.order, r.name.to_lowercase(), *id));
        let mut out = Vec::with_capacity(rooms.len());
        // Those still to do, the next one last.
        let within = |outer: Option<&str>| {
            let there = rooms.iter().rev().copied();
            there
                .filter(|(id, _)| self.room_around(id) == outer)
                .collect::<Vec<_>>()
        };
        let mut next = within(None);
        while let Some(room) = next.pop() {
            out.push(room);
            next.extend(within(Some(room.0)));
        }
        out
    }

    /// The room that room `id` is in.
    #[must_use]
    pub fn room_around(&self, id: &str) -> Option<&str> {
        let around = |id: &str| {
            let outer = self.rooms.get(id)?.inside.as_str();
            self.rooms.contains_key(outer).then_some(outer)
        };
        let outer = around(id)?;
        // Two servers that each put one in the other at the same moment make
        // a ring: the first by id is the outermost then, on every server.
        let (mut at, mut first) = (outer, outer);
        for _ in 0..self.rooms.len() {
            if at == id {
                return (first < id).then_some(outer);
            }
            first = first.min(at);
            let Some(next) = around(at) else { break };
            at = next;
        }
        Some(outer)
    }

    /// Room `id` and those around it, outwards.
    #[must_use]
    pub fn rooms_around<'a>(&'a self, id: &'a str) -> Vec<&'a str> {
        std::iter::successors(Some(id), |id| self.room_around(id)).collect()
    }

    /// Whether room `id` is `outer` or somewhere in it.
    #[must_use]
    pub fn room_within(&self, id: &str, outer: &str) -> bool {
        self.rooms_around(id).contains(&outer)
    }

    /// The room `body` puts room `id` (`None`: a new one) in, `inside`.
    ///
    /// # Errors
    /// [`Refused`]: 404 if there's no such room, 409 if it's that room or in
    /// it, or there would be more than [`MAX_LEVELS`].
    fn checked_inside(&self, id: Option<&str>, inside: &Value) -> Result<String, Refused> {
        let outer = match inside {
            Value::Null => return Ok(String::new()),
            Value::String(outer) if outer.is_empty() => return Ok(String::new()),
            Value::String(outer) => outer,
            _ => return Err(refused(400, "inside must be a room's id, or null")),
        };
        if !self.rooms.contains_key(outer) {
            return Err(unknown());
        }
        let mut levels = 1;
        if let Some(id) = id {
            if self.room_within(outer, id) {
                return Err(refused(409, "A room can't be inside itself"));
            }
            let depth = |room: &str| self.rooms_around(room).len();
            let there = self.rooms.keys().filter(|r| self.room_within(r, id));
            levels = there.map(|r| depth(r) + 1 - depth(id)).max().unwrap_or(1);
        }
        if self.rooms_around(outer).len() + levels > MAX_LEVELS {
            return Err(refused(
                409,
                format!("Rooms can be inside each other {MAX_LEVELS} deep"),
            ));
        }
        Ok(outer.clone())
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
    /// one there. `None` with several and none chosen. With no PC in it, the
    /// one of the room around it; never one of a room in it.
    #[must_use]
    pub fn room_pc(&self, room: &str) -> Option<&str> {
        for room in self.rooms_around(room) {
            let chosen = self.rooms.get(room)?.pc.as_str();
            if !chosen.is_empty() && self.server_room(chosen) == Some(room) {
                return Some(chosen);
            }
            let there = self.server_rooms.iter();
            let mut there = there.filter(|(_, r)| r.as_str() == room);
            if let Some((pc, _)) = there.next() {
                return there.next().is_none().then_some(pc.as_str());
            }
        }
        None
    }

    /// Removes a room. What was in it, rooms too, is in the room around it
    /// then, or in none.
    fn drop_room(&mut self, id: &str) -> bool {
        let outer = self.room_around(id).map(str::to_owned);
        if self.rooms.remove(id).is_none() {
            return false;
        }
        for room in self.rooms.values_mut().filter(|r| r.inside == id) {
            room.inside = outer.clone().unwrap_or_default();
        }
        let serials: Vec<String> = self.nodes.keys().cloned().collect();
        for serial in serials {
            if self.nodes[&serial].room.as_deref() == Some(id) {
                self.set_node_room(&serial, outer.as_deref());
            }
        }
        for device in self.devices.values_mut().chain(self.forgotten.values_mut()) {
            if device.room.as_deref() == Some(id) {
                device.room.clone_from(&outer);
            }
        }
        self.server_rooms.retain(|_, room| {
            if room == id {
                outer.as_ref().is_some_and(|o| {
                    room.clone_from(o);
                    true
                })
            } else {
                true
            }
        });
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
                    ..Room::default()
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
            json!({
                "id": id, "name": room.name, "inside": config.room_around(id),
                "pc": config.room_pc(id), "pc_chosen": room.pc,
            })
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
    // As the settings here have it: another server's status comes later.
    for node in state["nodes"].as_array_mut().into_iter().flatten() {
        let Some(serial) = node["serial"].as_str().map(str::to_owned) else {
            continue;
        };
        node["solo"] = json!(config.solo == serial);
        node["bluetooth_set"] = json!(config.node_bluetooth_set(&serial));
        if node["bluetooth"].is_object() {
            node["bluetooth"]["wanted"] = json!(config.node_bluetooth(&serial));
        }
    }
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

    /// `POST /api/v1/rooms`: `name`, and `inside` if it's in another.
    ///
    /// # Errors
    /// [`Refused`]: 400 for the name, 409 if it's taken or there are
    /// [`MAX_ROOMS`], as `Config::checked_inside`, or 500 if it can't be saved.
    pub fn add_room(&self, body: &Value) -> Result<Value, Refused> {
        let room = {
            let config = self.config();
            if config.rooms.len() >= MAX_ROOMS {
                return Err(refused(409, format!("There can be {MAX_ROOMS} rooms")));
            }
            let name = body["name"].as_str().unwrap_or_default();
            Room {
                name: checked_name(&config, None, name)?,
                order: next_order(&config),
                inside: config.checked_inside(None, &body["inside"])?,
                pc: String::new(),
            }
        };
        let id = super::quick::new_id()?;
        self.edit_settings(|c| {
            c.rooms.insert(id.clone(), room);
            Ok(())
        })?;
        info!("window: room {id} added");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/rooms/<id>`: `name`, `pc` (a server or client in it, or
    /// empty) and `inside` (the room it's in, or null).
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
            if let Some(inside) = body.get("inside") {
                room.inside = config.checked_inside(Some(id), inside)?;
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

    /// House (a) holds Upstairs (b), which holds Bedroom (c) and Office (d).
    fn house() -> Config {
        let mut c = Config::default();
        for (id, name, inside) in [
            ("d", "Office", "b"),
            ("a", "House", ""),
            ("c", "Bedroom", "b"),
            ("b", "Upstairs", "a"),
            ("e", "Garage", "gone"),
        ] {
            let room = Room {
                name: name.into(),
                inside: inside.into(),
                ..Room::default()
            };
            c.rooms.insert(id.into(), room);
        }
        c
    }

    #[test]
    fn rooms_hold_rooms() {
        let mut c = house();
        let order = |c: &Config| -> String {
            let rooms = c.rooms_in_order();
            rooms.into_iter().map(|(id, _)| id).collect()
        };
        assert_eq!(order(&c), "eabcd", "each before those in it");
        assert_eq!(c.rooms_around("c"), ["c", "b", "a"]);
        assert!(c.room_within("c", "a") && !c.room_within("a", "c"));
        // A PC around counts, one in a room beside it doesn't.
        c.server_rooms.insert(DESK.into(), "d".into());
        assert_eq!((c.room_pc("c"), c.room_pc("a")), (None, None));
        c.server_rooms.insert(DEN.into(), "a".into());
        assert_eq!((c.room_pc("c"), c.room_pc("d")), (Some(DEN), Some(DESK)));
        // What a removed room held goes to the one around it.
        c.set_node_room("N1", Some("b"));
        c.server_rooms.insert(DESK.into(), "b".into());
        assert!(c.drop_room("b"));
        assert_eq!(
            (c.room_around("c"), c.node_room("N1")),
            (Some("a"), Some("a"))
        );
        assert_eq!(c.server_room(DESK), Some("a"));
        // Two servers put a in c and c in a at once.
        if let Some(room) = c.rooms.get_mut("a") {
            room.inside = "c".into();
        }
        assert_eq!((c.room_around("a"), c.room_around("c")), (None, Some("a")));
        assert_eq!(order(&c).len(), c.rooms.len(), "none is lost");
    }

    #[test]
    fn a_room_goes_in_another_but_not_in_itself_or_too_deep() {
        let c = house();
        let put =
            |id: Option<&str>, inside: Value| c.checked_inside(id, &inside).map_err(|e| e.status);
        assert_eq!(put(Some("d"), json!("e")), Ok("e".into()));
        assert_eq!(put(Some("b"), Value::Null), Ok(String::new()));
        assert_eq!(put(Some("a"), json!("a")), Err(409));
        assert_eq!(put(Some("a"), json!("c")), Err(409), "in what it holds");
        assert_eq!(put(Some("a"), json!("e")), Err(409), "four deep");
        assert_eq!(put(None, json!("c")), Err(409));
        assert_eq!(put(None, json!("b")), Ok("b".into()));
        assert_eq!(put(None, json!("nowhere")), Err(404));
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
