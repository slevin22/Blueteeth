# Rooms

Status: designed 2026-12-24 with the owner; being built. Until then a "room" is a node's name.

A **room** is a place that holds nodes, PCs (servers and clients) and devices. It has a name of its own.

## What is in a room

| | How it gets there |
|---|---|
| Nodes | Chosen; a room can have several |
| Servers and clients | Chosen; one of them can be the **room's PC** |
| Devices, connected | By themselves: the room of the node they are connected to |
| Devices, asleep | Their **home room**, if one is chosen; else no room |

- A node or PC is in one room or in none ("No room").
- Deleting a room empties it. What was in it stays set up, in no room.
- A PC's own adapter used as a node is in that PC's room, unless a room is chosen for it.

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

Home; Devices (with Pair); Play (Players, Quick switches, Automations); Nodes (Nodes, Firmware); Diagnose (What
happened, Test, Signal, Log); Network; Settings; Guide. A client has Home, Devices, Diagnose, Network and Guide.
Old links open the matching tab.
