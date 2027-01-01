//! The rooms in the settings (docs/rooms.md).

use crate::refused::{refused, Refused};
use crate::settings::{Config, Room};
use serde_json::Value;

/// The most rooms.
pub const MAX_ROOMS: usize = 64;

/// The most rooms one in the other, such as House, Upstairs and Bedroom.
const MAX_LEVELS: usize = 3;

/// The longest name, in characters.
const MAX_NAME: usize = 64;

/// The refusal for a room that isn't there.
#[must_use]
pub fn unknown() -> Refused {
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

/// `name` as room `id`'s (`None`: a new one), trimmed.
///
/// # Errors
/// [`Refused`]: 400 if it's empty, too long or has control characters, 409
/// if another room has it.
pub fn checked_name(config: &Config, id: Option<&str>, name: &str) -> Result<String, Refused> {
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

/// Where a new room goes: after the others.
#[must_use]
pub fn next_order(config: &Config) -> u16 {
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
    pub fn checked_inside(&self, id: Option<&str>, inside: &Value) -> Result<String, Refused> {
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
    pub fn real_room<'a>(&self, room: Option<&'a str>) -> Option<&'a str> {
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
    pub fn drop_room(&mut self, id: &str) -> bool {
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
    pub fn make_rooms(&mut self, pcs: &[String]) {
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
