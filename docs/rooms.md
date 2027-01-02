# Rooms

Status: built 2026-12-24 (0.9.0); rooms in rooms 2026-12-25. Before 0.9.0, a "room" was a node's name.

A **room** is a place that holds nodes, PCs (servers and clients), devices and other rooms. It has a name of its own.

## What is in a room

| | How it gets there |
|---|---|
| Nodes | Chosen; a room can have several |
| Servers and clients | Chosen; one of them can be the **room's PC** |
| Devices, connected | By themselves: the room of the node they are connected to |
| Devices, asleep | Their **home room**, if one is chosen; else no room |

- A node or PC is in one room or in none ("No room").
- Deleting a room empties it. What was in it, rooms too, stays set up: in the room around it, or in no room.
- A PC's own adapter used as a node is in that PC's room, unless a room is chosen for it.

## Rooms in rooms

A room can be in another, three deep at most: Bedroom in Upstairs in House. On Home, under **Edit rooms**,
drag a room by its handle onto another (or beside the cards to take it out), or choose it under **Inside**.
Names stay unique. A room can't go into itself or a room it holds.

An outer room counts everything in the rooms it holds:

| | With rooms in it |
|---|---|
| Home | Its card holds theirs, counts their devices, and can be folded away (on that screen only) |
| Devices | Filtering by it, or searching for its name, finds theirs too |
| Automations | "A device connects in", "first device in", "empty" and "is in" go by all of them. Going from one of its rooms to another isn't coming to it. "Any room" means the room itself, once, not those around it |
| Quick switches | Go through the PCs of all of them |

- **The room's PC** is its own; with no PC in it, that of the room around it. Never one of a room it holds.
- A quick switch for a room with no PC in it goes by the nearest room around it that has one.
- Choosing a node goes by signal, and a node's area in Home Assistant is the room it's in, as before.
- If two servers put two rooms in each other at the same moment, the first by id becomes the outer one everywhere.

`PATCH /api/v1/rooms/<id>` `{"inside": id or null}`, also in `POST /api/v1/rooms` (`service/src/web/places.rs`).

## What it changes

- **Home** shows rooms with what is in them, and is where they are added, renamed, put in order and deleted.
- **Nodes** have names of their own ("TV shelf" in "Living room") and are listed by room.
- **Choosing a node** ([room-choosing.md](room-choosing.md)) goes on comparing every node's signal. A move
  between two nodes of one room isn't a change of room.
- **Log, Diagnose and Home Assistant** name the room, and the node where it matters. A node's area in Home
  Assistant is its room. Entity ids stay the same.
- **Play where I am** (off by default): a device plays on the PC of the room it connects in.

## Moving over

At the first start with rooms, each node that has a name and no room gets a room of that name; nodes of the
same name share one. The nodes keep their names. PCs start in no room. A server of an older version keeps
showing node names.

## Pages (owner, 2026-12-24)

Arranged anew on 2027-01-01: [gui-plan.md](gui-plan.md) §3 and §3.2. Rooms are changed on Home only; wherever else
something is put in a room, the list ends with "New room…". Home shows a room's TVs and consoles too: they're where
the node they're reached through is. Home → Map draws the rooms, also as a floor plan.

## Connecting through a chosen node

On Home, drag a device onto a node, or click the device and pick one under **Connect through**. A device that's
connected is dropped from the node it's on, and the controller stays plugged in for games meanwhile (the
grace period). If it switches off instead of coming back, press its home button, or a key. A sleeping one
connects there the next time it's woken, within 90 seconds.

- **Bluetooth LE** devices (Xbox controllers, most keyboards and mice) are connected by the node Blueteeth
  picks, so they go straight to it once it hears them. If only other nodes hear one for 4 seconds, it connects
  through one of those, and Home says it didn't reach the node. From then on no server drops it.
- **Classic** devices (PlayStation and Switch controllers) call every node at once and the first to answer
  gets them. When that's the wrong one, it's dropped again, at most twice, whichever servers' nodes those are.
  A node that can't drop a device (firmware before 0.11.1) keeps it.
- **Headphones and speakers** look for no node once dropped, so the chosen one calls them
  ([audio-plan.md](audio-plan.md)). It needs firmware 0.27.0.
- It holds for this once. Later, the usual rules decide ([room-choosing.md](room-choosing.md)), and the node
  it used last has an advantage there.
- It needs node firmware 0.11.1 or later on the node it leaves, and Blueteeth 0.9.0 or later on the server
  holding that node. The window says which to update.

`POST /api/v1/devices/<address>/node` `{"node": serial}` (`service/src/web/through.rs`). Between servers, the "room"
messages `wish`, `wish_drop` (dropped again) and `wish_missed` (given up, sent before the device is connected
elsewhere) keep them in step.

`POST /api/v1/rooms/place` `{"node": serial, "room": id or null}` puts a node in a room, and changes nothing else; with
`server` in place of `node`, a PC.
