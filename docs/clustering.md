# Blueteeth clusters — design (2026-12-17), built

**Status: design, rewritten 2026-12-17 around key slots at the owner's request; 8 slots and
single-server slot changes approved. Built and released in 0.3.0; what was built is noted in each section.** Replaces the main/joined model of `docs/multi-computer.md` (built
2026-12-16) with true peers, as the owner chose on 2026-12-17: any server can hold nodes,
every server's window manages everything, and when a server goes away the others carry on
without it. Also in scope: clearer joining steps, and the bug where a joined server shows
offline on Home while devices play on it (gui-plan §9).

## Terms (owner, 2026-12-17)

- **Node:** the boards (Pico, ESP32) that connect Bluetooth devices, as before.
- **Server:** a cluster member: the full Blueteeth install, with every management control. All
  servers in a cluster are equal.
- **Client:** a separate, smaller install (its own exe) for a PC that uses Blueteeth but doesn't
  manage it. Full functionality for the nodes joined to it and the devices mapped to it; no
  management ability. See [Clients](#clients).
- **This PC:** the machine whose window you're looking at, server or client.

## What changes for the owner

- Servers join a **cluster**. There is no main: every server in it is equal.
- Any server's window shows every node, device and server in the cluster, and can change
  anything: names, settings, where each device plays, pairing, node updates.
- A Wi-Fi node is linked to one server at a time (its **holder**). If that server goes
  off, the node moves to another one by itself within about 15 s, and its devices carry on.
  A USB node is held by the server it's plugged into.
- Devices still play wherever their "Plays on" setting says, whichever server holds their
  node.
- A server that's lost or compromised is switched off for every node from any other
  server's window, with no USB flashing and no firmware rebuild.

## Key slots

Each node keeps a small, fixed number of **key slots**: **8** (owner, 2026-12-17: up to a fixed
number of keys, so nodes aren't loaded too heavily; 8 approved the same day). The cluster has the same 8
slots. Each slot is either **empty**, **in use** or **disabled**.

- **What a slot holds, cluster side:** an ECDSA P-256 **signing key** and, per node, that
  node's **link key for the slot**. A server is given one slot; it keeps that slot's signing
  key and link keys and nothing of the other slots.
- **What a slot holds, on a node:** the node's **link key for that slot**, 32 random bytes
  made when the slot is filled (not derived from the serial: a USB device giving a real
  node's serial must never be handed that node's key, as today), and the slot's **signing
  public key** (65 bytes). Per node, so a link key read out of one node opens no other node. About
  100 bytes a slot, 800 bytes for all 8, in the same flash record as today's key.
- **More servers than slots:** servers **share a slot** (the owner's rule). The cluster
  gives a new server an empty slot while there is one, and after that the slot with the
  fewest servers. Slot-mates hold the same signing key and link keys (shared among them only).
- **Why it works for revoking (the owner's point):** a compromised slot is disabled on every
  node by servers on *other* slots, which still reach every node. The servers that shared
  the disabled slot are then **rotated**: given a fresh signing key and new link keys in a free slot
  (or the same slot number, refilled), which the others push to every node.
- **First slot:** a node's first key comes over USB as today (`NET_SETUP`), into slot 0. The
  signing key built into the firmware is slot 0's at first. The node's current key and the PC's
  current signing key become slot 0 when it updates to the slot firmware, so nothing is set up
  again.

### The shared slot (owner, 2026-12-23)

**Every server has a key for every node at all times.** A server's own key gets onto a node only while
some server holds the node and the key's server is online too, so a node that was off when a server
joined, or two systems on one PC that never run together, left servers without a key for good.

- **Slot 7 is every server's.** Servers claim slots 0 to 6; a server already in slot 7 keeps it, and
  that cluster has no shared slot until it moves.
- **One secret for the cluster's servers**, the secret item `secret/shared_slot` of the shared table, so
  a server has it from the moment it has joined. A node's link key for the slot is HMAC-SHA256(secret,
  `blueteeth shared slot ` ‖ serial): every server can make it for every node, and a key read out of one
  node opens no other.
- A server that holds a node fills the slot itself; no other has to be online. **A node needs to be
  linked once**, to any server, and is reached by all of them from then on, those that join later too.
  The server that then links to it gives it its own key as well, and uses that from there on.
- **When a server leaves or is removed**, one of the others (linked, lowest id) makes a new secret, and
  each node gets its new key when it is next linked. The two secrets from before are kept, so a node
  that was off meanwhile is still reached. Until it has the new key, the removed server could reach it
  too, as with its own disabled slot. For a server **lost or compromised** the old secret isn't kept:
  a node that was off is reached by the other servers' own keys, or set up again over USB.
- **Clients don't have the secret** (up to 0.9.4 they did). A client that holds a node gets
  that node's link key for the slot from any server linked to it, and no other node's. A client that
  knew the secret (one of 0.9.4 or earlier, or a PC in the moments before it says it's a client) counts
  as a server that left: a new secret is made, once every server is new enough not to hand it on.
- The slot signs no firmware: its signing key's private half is thrown away when it's made.
- Servers up to 0.5.0 leave the slot alone; it is filled when a newer one holds the node.
- What it costs: any one server's files now open a link to every node, not only by its own slot. A
  server could already set any slot of a node it holds, so a member was trusted with the nodes before.

## Changing a node's slots: any server in use (decided)

The owner chose (2026-12-17) that **any server on a slot in use can add, replace or disable a
node's slots on its own**, over its link or over USB. A two-server cluster is expected to be
common, and it must never lock itself out: with one server down or lost, the other can still
manage every slot.

- A slot can't be refilled by a server on a disabled slot: a disabled slot takes part in
  nothing.
- **Risk, accepted for now:** a server that is taken over could disable every other slot and
  keep the nodes. Recovery: plug each node into a healthy server over USB once (USB always
  wins, as `NET_SETUP` does today), which can re-enable or refill every slot. The window says
  this on the "Lost or compromised" action.
- Each node logs every slot change with the slot that made it, and the window shows the last
  change per node, so an unexpected one is visible.
- **Held off, not dropped:** requiring two slots to agree on a change (with a fallback for
  one- and two-server clusters) can be added later without changing the slot record; the
  message already says which slot proposed it.
- A node holding a link to a revoked server learns of the change only when that link drops
  (it can't hear the others while linked). The cluster remembers disabled slots and tells every
  node as soon as it connects to a healthy server; the window shows any node that hasn't heard
  yet, and offers to restart the node over its other link or over USB.

## Firmware changes (Pico and ESP32)

- **Slots in flash:** 8 records of {state, link key, signing public key, a change counter}.
  Wiped and rewritten as one flash record, with the old copy kept until the new one is checked,
  as the update partition is today.
- **Link version 3** (`protocol/tunnel.md` §8): the service answers the hello with the slot
  number it uses (one byte, beside its nonce and public key). The node uses that slot's link
  key; an empty or disabled slot is refused. Otherwise as version 2 (X25519, forward secrecy).
- **Beacon version 2** (§18): carries the slot number (one byte), tagged with
  K_disc = HMAC(that slot's link key, `blueteeth discovery`). The node checks one tag per beacon
  as today. Freshness (timestamps) stays per node, across slots.
- **Signed updates** (§9.1): an image is accepted if it is signed by the signing key of any slot
  in use; the update request says which slot (one byte).
- **New messages** (service ↔ node): `SLOTS_GET` / `SLOTS` (which slots are in use, disabled or
  empty, with each key's fingerprint and change counter; never a key), `SLOT_PROPOSE` (slot
  number, change kind, new link key and signing public key if adding, sealed inside the link
  like every other frame), `SLOT_RESULT` (applied, or refused and why).
- **Old firmware:** a node still on single-key firmware only talks to slot 0's servers; the
  window says it needs the update before the rest of the cluster can reach it.
- Flash and RAM: about 1 KB of flash for the record, a few hundred bytes of RAM; both boards
  have room (to be measured on the ESP32 with Wi-Fi and Bluetooth on, given Fix 1's tight
  memory).

## Membership and trust

- **What every member holds:** its own slot's signing key and node link keys, the per-pair link keys
  to each other member, and the cluster's shared data: the bonds master copy and the shared
  Bluetooth address with its keys (every node needs these to recognise devices, so every
  server sees them; they're Bluetooth secrets, not keys that control nodes).
- **What no member holds:** another slot's signing key or link keys.
- **Joining** reuses the join exchange of §19.1 (100-bit one-use code, X25519, proofs), with
  clearer steps in the window:
  1. On **any server already in the cluster**: Network → Servers → "Add a server"
     shows a code.
  2. On the **new server**: Network → Servers → "Join a cluster", type the code and that server's
     name (looked up by DNS, then mDNS as `<name>.local`), or its address if the name isn't
     found (built 2026-12-17: the code card shows the server's name first, its address as the
     fallback). A name typed here is kept as that server's address, so it's found again by
     name when its IP changes.
  3. The new server gets a link key with every member, a slot (a new one, or shared), and
     the cluster's settings and shared data. For a new slot, the member it joined through pushes
     it to every node (others do it for nodes that member can't reach).
- **Removing a server:** from any other window. Its links are dropped everywhere. If it had a
  slot of its own, the slot is disabled on every node. If it shared a slot, that slot is
  disabled and its slot-mates are rotated to a fresh one.
- **Compromised:** the same as removing, from the window's "This server was lost or
  compromised" action, which also rotates every slot-mate at once.
- **Rotating** any slot on demand (Network → Servers → a server → "New keys…"), for routine
  key changes.

## Pausing a server (owner, 2026-12-23)

**Network → Servers → ⋯ → Pause** takes a server out of the cluster's work for a while, such as while
the servers are updated one by one, so two versions never act on each other's data. From any server's
window, for any server. It lasts over restarts and updates, until somebody presses **Resume**.

| Paused | Goes on |
|---|---|
| Settings, pairings and every other shared item, both ways | The links between the servers, and each one's status in every window |
| Devices playing across it: to the others it is as if it were off ("When a server is offline") | Actions on its nodes from other servers' windows |
| Choosing rooms together, quick switches, filling its key slot on nodes the others hold | Pausing, resuming, removing and new keys |
| Nodes on Wi-Fi: it leaves them to another server that takes Wi-Fi nodes (if there is none, it keeps them) | Nodes on USB, for the devices that play on it |
| Connecting to Home Assistant, if another server can | |

- Changes made meanwhile on either side are kept, and shared when it's resumed: for each item the
  newest wins, as after any time apart.
- **How it's told.** Who is paused is an item per server (`paused/<server id>`: on, and when), and goes
  in every server's status every 2 s as well, as a paused server gets nothing by the table. The latest
  change counts. A server that was off hears of it as it links.
- A server from before this (0.5.0) doesn't know it is paused: the others send it nothing and take
  nothing from it. It still holds the nodes it holds.
- **By itself, for versions that don't fit.** Every status has the server's version and the oldest it
  can work with (`service/cluster/src/computers/pause.rs`, `OLDEST`). Two servers of which one is too old for
  the other are paused towards each other, and go on by themselves once it's updated. 0.5.0 fits every
  version so far. `OLDEST` is raised with a change an older server would take wrongly or spoil.
- It's shown wherever servers are: a red **Paused** on Home and Network, "1 server is paused" at the top
  of Home, and on the paused PC itself a strip on every page.

## A server that plays no devices (owner, 2026-12-24)

**Network → Servers → ⋯ → Play no devices**, or `blueteeth-setup play-devices off` on the server itself, is
for a headless server, or a PC nobody should play on for now: it holds nodes and shares everything as
before, but no device ever plays on it. **Play devices** turns it back. Any server's window can set it for
any server, also one that is off.

On the PC itself, the tray icon's menu has it as **Disable playing on this PC**, ticked while it plays none.
It is greyed out, with the reason, on a client and on the last server that plays.

- It's no choice in **Plays on**, in Home Assistant's select or for **Steal device**, and the API refuses it
  (409). Quick switches skip it, also when it's in their list.
- Devices set to play there follow the default from then on. If the server was the default, the server whose
  window it was set in takes its place, or else the first other one by name.
- A device whose PC is off waits rather than fall back to a server that plays none, whatever **When a server is
  offline** says.
- One server has to play devices: the last one can't be set. Outside a cluster the setting means nothing.
- **How it's told:** an item in the shared table, `plays_nothing/<server id>` (`service/cluster/src/computers/players.rs`).
  A server before 0.7.0 keeps it without using it, so if one holds a node, it can still send a device
  there: update them all.

## Links between servers

- Every pair of servers keeps the existing server link (§19.2, link version 2,
  ChaCha20-Poly1305) **both ways: one connection dialled by each side**, each side a node to
  the other on the connection it dialled, so either can send devices to the other (built
  2026-12-17; one connection carrying both roles would have needed every node message to work
  both ways on it). A pair joined before this links back by itself: the joined side dials main
  when main next links in.
- A device's reports go from its node's holder straight to the server it plays on; outputs
  (rumble, lights) come back the same way. No chains: at most one hop between servers.
- New service-only messages on that link carry the shared state (below) and forward requests from
  one window to the server that holds a node.

## Shared state

- Settings (the whole settings file: device names, "Plays on", profiles, rooms, node names and
  settings), the bonds master copy, the member list and the slot table (who has which slot,
  which are disabled; no secrets) are shared by every member.
- How it's kept and copied: [Sharing: how it works](#sharing-how-it-works) below. In short,
  each change is stamped, the newest change to an item wins, and servers catch up with each
  other when they reconnect. A cluster split in two (a network fault) keeps working on both
  sides and merges when it heals.
- **Per-server settings: a shared default, overridable per server** (owner,
  2026-12-17). Settings that can differ between servers (the window's port, "Remote access",
  starting with the PC, and any other setting that is about one server rather than the
  cluster) have one **cluster default**, shared like everything else. Each server can **enter
  its own value** to override the default; **clearing the field** goes back to the default. A
  change to the default reaches every server that hasn't overridden it.
  - Stored as the default plus, per server, an optional override: the effective value is the
    override if set, else the default. Both are shared, so any window can see and change any
    server's overrides.
  - A server applies only its own effective values (a window port change takes effect on
    that server only, and only if the port is free there; if not, it keeps its current port
    and the window says why).
- Not settings, so never shared: logs and the server's own USB/IP state.

## Sharing: how it works

**No database** (owner, 2026-12-17). The shared data is small (today's settings, device names
and pairings come to under 3 KB; a large cluster stays in the tens of KB), and no embedded
database copies data between machines, so one would add a crate and its upkeep without doing
the hard part. A database is for later only if something needs long histories (statistics),
and then on one server, outside the sharing.

**Why every server accepts changes on its own (no leader, no majority vote).** Leader and
majority schemes (Raft and the like) need more than half the servers up to change anything: in
a two-server cluster, nothing could change while either was off. Instead every server applies
changes at once and the servers reconcile.

**Items.** The shared data is a table of items, each with a key, a value and a stamp:

- One item per setting field, keyed by its path in the settings file under `settings/`:
  `settings/devices/<address>/plays_on`, `settings/devices/<address>/name`,
  `settings/nodes/<serial>/home`, `per_server/default/network/port` (a cluster default), `per_server/<server id>/network/port` (one server's own value), and so on (the
  wire format is protocol/tunnel.md §21). Two servers editing different fields of the
  same device never conflict; only the same field can.
- One item per pairing (by device address), per member (server or client), per slot entry
  (state and key fingerprints, no secrets), and the shared Bluetooth address.
- Values are JSON. An item can be **deleted** (see below).

**Stamps.** Every change carries a stamp: (time in ms, a counter, the id of the server that
made it), from a **hybrid logical clock**: a server that receives a stamp later than its own
clock moves its clock past it, so a change made after seeing another always sorts after it,
even on a server whose clock runs slow. For each item the **higher stamp wins** (time, then
counter, then server id, so every server picks the same winner).

**Sending changes live.**

- A change made in a window is stamped, applied and saved on that server, then sent at once to
  every connected server and client over the encrypted links they already share (§19.2), as
  new service-only messages: `SHARE_CHANGES` (a batch of items with stamps).
- A server applying changes from another server writes its settings field by field: a field
  edited in its own window while the changes were being applied keeps that edit, and the edit is
  stamped and sent next (the window doesn't wait for the sharing; before 2026-12-18 such an edit
  could be lost when a change for the same device arrived in the same second).
- A server that applies a change it didn't already have passes it on once to the others, so a
  change still spreads when one link is down. Duplicates are recognised by their stamp and
  dropped.
- A client is sent only what it may read, and a server takes only a few changes from it
  ([Clients](#clients)). Between a server and a client the digest and index cover only what a client
  may read, so the two compare equal. With one of 0.9.4 or earlier at the other end the digests can
  stay different; the indexes then show there's nothing to fetch, once per digest.

**Catching up.**

- When two servers link up, each sends `SHARE_DIGEST`: a SHA-256 fingerprint of its whole
  table (keys and stamps). Equal fingerprints: done.
- Otherwise each sends `SHARE_INDEX` (every key with its stamp, no values), and each asks the
  other with `SHARE_FETCH` for the items where the other's stamp is higher. No change log is
  kept: comparing the whole table is cheap at this size.
- The digest is also exchanged every 60 s on every link, to repair anything missed.

**Deletions.** A deleted item (an unpaired device, a removed server) stays as a **deleted
marker** with its stamp, so a server that was off doesn't bring it back. Markers are dropped
after 90 days, once every other server in the cluster has held the same table since: one that is
away longer still finds the marker when it's back, and doesn't revive the item. (Servers up to
0.5.0 drop them after 90 days whatever the others have.)

**Exceptions to "newest wins".**

- A **disabled slot** stays disabled whatever the stamps say, until it is refilled with new keys
  (a new key fingerprint).
- A **removed member** stays removed; it can only come back by joining again with a code.

**Storage, on every server and client.**

- In memory: the table. On disk: `shared.json` beside the settings file (`C:\ProgramData\Blueteeth`;
  `/var/lib/blueteeth/.config/blueteeth` on Linux), written by writing a temporary file and renaming it over the old
  one (as the secrets files are written today), so a crash or power cut never leaves half a
  file. Saved within 1 s of a change (changes in that second are saved together).
- Shared secrets (pairings, the shared Bluetooth address and its keys) are items whose values
  go to `shared-secrets.json` in the secrets folder instead, with its permissions. They travel
  only over the encrypted links and are never logged, as today.
- Each server's slot signing key and node link keys (shared only with its slot-mates), and its
  link keys to the other servers, stay in the secrets folder as today.
- The first time the new service runs, today's `config.toml`, `device-names.toml`, `bonds.bin`
  and `identity.bin` become the starting table (stamped with that moment), and the old files are
  kept as they are, unused, for going back.

**As built (2026-12-17, `service/cluster/src/computers/sharing.rs`).**

- Every second each server looks for changes to its settings, pairings and secrets, and in any
  case every minute compares them all with what it last saw, and stamps what changed
  (also just before taking changes from another server, so an edit not yet stamped is never
  undone by one); the changes go to every linked server at once. Share messages travel on
  both connections of a pair; a digest is sent when a link syncs and every 60 s.
- **Adopting:** a server that joins a cluster takes the cluster's settings: it drops its own
  items and publishes nothing of its own until it has caught up once from a server already in
  it: it has the whole answer to its `SHARE_FETCH`, or the same table. A live change that comes
  first doesn't count. That it is adopting is saved in `shared.json`, so a restart meanwhile
  changes nothing. In a pair joined before clusters, the joined computer is the one that adopts.
- **A server of a cluster with no table** (its files are gone or can't be read, or it was last
  run by a version up to 0.5.0 on Linux, which didn't save it) adopts too, and takes everything:
  its own per-server values as the cluster has them, and pairings the cluster forgot are
  forgotten. Until it reaches another server it runs on its own files and shares nothing; edits
  made on it meanwhile give way to the cluster's. If two servers that both lost theirs link, the
  one with the lower id starts the table again. A server left with no other goes on with its own.
- **What is an edit:** a field that differs from when this server last looked at it, never one that
  merely differs from the table. So a change that can't be saved or used here isn't undone
  elsewhere, and a field a server doesn't know is left as it is. Applying another version's
  settings leaves out the fields this version can't read. At a start, `config.toml` says in its
  first line which version wrote it: what isn't in another version's file (or one without that
  line) is taken from the table, and what isn't in this version's own file was removed or reset.
- **Files that can't be read:** a field of `config.toml` this version doesn't know or can't use is
  left out and logged, and the rest is used. One that isn't valid TOML is moved to `config.toml.bad`
  (`.bad-2` and so on) and a damaged `bonds.bin` to `bonds.bin.bad`. They, and ones that are
  missing, are filled again from the table; the defaults standing in for them are never shared.
  (To go back to the default settings, use Reset, not deleting the file.)
- **Per-server settings (built 2026-12-17):** all of General, and Network's Wi-Fi
  nodes, discovery, port and phone access, and Advanced's USB/IP and window ports, log detail,
  log days and update address. Each field has a cluster default (`per_server/default/<field>`)
  and optional per-server values (`per_server/<server id>/<field>`); a server applies its own
  value, else the default. An edit on a server's own settings page becomes its own value when
  it differs from the default. The first server to share a field seeds its default; a PC
  joining a cluster keeps its values, those that differ becoming its own, except Network's Wi-Fi
  nodes (owner, 2026-12-23): a new server has them off, so it takes the cluster's setting. If two linked servers
  seed one default at once, the one whose seed loses keeps its value as its own. Advanced's
  firmware file (a path on that PC) is never shared. Window (owner, 2026-12-17): Settings →
  General and Advanced, and Network's settings, start with **Change settings for**: the whole
  cluster (the default) or one server. Each per-server row shows the picked server's value,
  marked "Per server" with whose it is; a server with its own has "Use the cluster default".
  Every server's window shows the same choices and values.
- **Home Assistant is one setup for the cluster (owner, 2026-12-17).** The `mqtt` settings are
  shared like any other (only `mqtt/ca_file`, a path on that PC, stays each server's). The broker
  password record and the device-id key are secret items (`secret/mqtt/password`,
  `secret/mqtt/id_key`), so every server can connect and names devices alike; a removed password
  is removed everywhere, and the id key is only ever replaced (a joining server takes the
  cluster's). **One server connects at a time:** of this server and the members not offline (link
  down past the grace period), the one with the lowest key slot, then id
  (`Computers::mqtt_elsewhere`). The others stand by (the window says which server connects) and
  take over when it goes offline; when it's back it takes over again. A server stepping down
  disconnects without saying `offline`, and the connected server answers a late `offline` on
  `<base>/status` (an old connection's last will) with `online`. Clients are given neither the password
  nor the id key and never connect. It publishes every node and
  device of the cluster, and passes Home Assistant's node commands (Bluetooth, restart,
  identify) and device Bluetooth reconnects to the server holding them, as the window does.
- **Known nodes:** each server records the nodes it sees under `nodes/<serial>`, so every
  server's Nodes page lists every node, offline when no server holds it (2026-12-17: a server
  with Wi-Fi nodes off and no link listed none).
  **Last seen:** the item also has `last`, `{"at": <Unix ms>, "server": <server id>, "link":
  "usb" | "wifi" | "adapter", "where": <text>}`: when a server last held the node, over which link
  and where (a Wi-Fi node's address and port as the server saw them, a serial node's port, `USB`;
  none for the PC's own adapter). A server writes it when a node connects, when it stops, and
  every 10 minutes while it stays connected (so a server that loses power still leaves a recent
  time), never for a main computer's link, and on a stop only into an item that is still there
  and still its own, so a forgotten node isn't brought back. A client may write it only with its
  own id as `server` and the rest of the item unchanged. Older servers pass the field on; an item
  without it shows nothing. The state's nodes have `last_seen`: `null` while a server holds the
  node, else `{"at": RFC 3339, "server": name or null if that server has left, "this", "link",
  "where"}` (this server's own record when it is newer), and the Nodes page shows it for offline
  nodes ("Last seen 23 Dec, 14:05 by DESK-PC over Wi-Fi, at 192.168.1.60:51234").
- **One turn at a time:** a tick, a received share message and a per-server edit each hold the
  sharing's turn lock from reading this server's settings to applying the table's changes, so a
  tick can't stamp settings read before another server's change over it. The window never takes
  it (it holds the settings while reading the table).
- **"This PC"** (`this` in the default computer and a device's computer) is shared as the
  server's id and read back as `this` on that server.
- **Pairings** are shared as secret items `secret/bonds/<address>/record` (hex) and `.../name`;
  the shared Bluetooth identity as `secret/shared_identity`. Taken from another server, a pairing goes
  into that server's master copy and on to its nodes as a backup import would; a forget is a
  deleted marker, and the server forgets it on its nodes too. A joining server keeps its own
  pairings (they merge) but takes the cluster's identity in place of any it has, and gives it
  to its nodes that used the old one, pairings or not. A device paired under the old address
  needs pairing again. No server replaces the cluster's identity with its own. Versions up to
  0.5.0 have it as `secret/identity` and do write their own over it, so that item is only read by
  a server joining a cluster of such servers, and only written while there is none. The first
  server to be updated gives the cluster its identity; the others take it when they're updated.
  Two clusters' servers linked together settle on the later one.
- **Members and slots (step 5, `service/cluster/src/computers/cluster.rs`, `protocol/tunnel.md`
  §21.5):** each server claims a slot with its own slot signing key (`slots/<n>`) and keeps
  its member item (`members/<id>`). When two claim one slot (two PCs that both default to slot
  0), the one that held nodes before clusters keeps it, else the earlier claim; the other moves
  to a free slot. A node's holder fills the cluster's slots the node lacks after every `SYNC`
  (its own slot itself; another server's slot by asking that server, which sends the keys
  through the holder) and disables the cluster's disabled slots. When the slots change, a holder
  asks its nodes for theirs at once (`SLOTS_GET`), and every 10 s while one lacks something.
- **Joining:** "Add a server" works from any member; the member that added it introduces it to
  every other member (asks the new server for a join code per member and hands it over), so
  every pair links with its own key. A server introduced this way keeps its settings (it
  already has the cluster's).
- **Missing links:** a member that was off or out of reach just then has no link with the new one:
  each shows the other as not linked, and not the nodes it holds. From 0.6.4 every server's status
  says whom it links with (`links`: id → whether the link is up), and a server connected to both of
  such a pair introduces them again (`service/cluster/src/computers/mend.rs`): after a minute, then twice as
  long after each try, up to 30 minutes. Of several that could, the first by id does it, and the two
  take turns at connecting to the other, in case a firewall lets only one through. One of the pair
  and the one introducing them need 0.6.4. A join code you opened is never replaced by this.
- **Removing** marks the member removed and disables its slot; every member drops its links and
  keys when it sees that. **New keys** (from any member's window): the server makes a new slot
  signing key and moves to a free slot (an empty one, else a disabled one; or refills its own);
  the old slot is disabled. A node's link key from before is kept (`node-<serial>.old`) and still
  lets the node in until it has the new one, and this server disables the old slot on it only
  then, so a node that is off, or misses a change, is never cut off from Wi-Fi. A server that
  finds its own slot disabled by another makes new keys by itself.
- **Lost or compromised** removes the server and then has **every** remaining server make new
  keys: a node's holder sees other slots' link keys in passing, so a compromised server may have
  kept some. (For the security review: a member can ask any slot's server for a node's keys;
  limiting `check` to a node's actual holder needs the holder to be known cluster-wide.)
- **Tested** in one process with three servers: claims, introductions, fills, removal, new keys,
  compromise, and a node moving to another server with the key that server gave it. The same
  with a real Wi-Fi node waits for the second PC to run this build.
- **Window (step 6, first part):** Network → Servers lists every server with its link state
  (from this server's own link to it, which fixes "shows offline while playing"), round trip
  and key slot; New keys, Remove, Lost or compromised and Leave the cluster; the 8 key slots
  with who uses each; and the joining steps in the owner's direction: "Add a server" on a
  server in the cluster shows the code, "Join a cluster" on the new PC takes it (and the
  cluster's settings). All of it stays on this PC (not from phones and tablets).
- Not built yet: servers sharing a slot once all 8 are used (a server finds no free slot and
  says so). Clients came later: see [Clients](#clients).

**Mixed versions.** Every share message carries a sharing version. A server keeps and passes on
items it doesn't understand, untouched, so a newer server's settings survive an older one. A
server whose sharing version is too old for the cluster is told so, and its window and the
others' say it needs updating.

**What the owner sees.** If two servers change the same field while they can't reach each
other, the later edit wins when they reconnect, and the window shows a note: the change that
was replaced, and on which server it was made. That's the only case where an edit is lost.

**Tests.** Three services in one test process over loopback: changes spread; a server off
during changes catches up; a split cluster merges as the rules say; a slow clock still orders
changes it has seen; deleted markers keep items deleted; unknown items survive an older server.

## Managing from any window

- Any window can change any shared setting; it's saved there and sent to the others.
- Actions on a node (pair, Bluetooth on/off, node settings, reconnect, update, flash over USB)
  go to the node's holder, which runs them; the window shows the result as today.
  Built (2026-12-17): each server sends the others its own nodes and their devices (every 2 s; since
  0.9.1 only when they change, to servers that say they keep the last status, and whether a server is
  there is its link's to say rather than a 6 s timer's)
  (`status`, tunnel.md §21.5), shown with "Held by"; a node request (Wi-Fi, scan, update,
  Bluetooth, settings, identify, restart, identity) or a device's reconnect-Bluetooth,
  identify or diagnose for a node another server holds is passed on to it (`http`) and its
  answer shown. Still here: pairing (it scans on the local nodes), and flashing over USB (the
  board is on the PC it's plugged into).
- Updates: any server signs with its own slot's signing key.

### Upgrading every server

**Check now and upgrade all servers** (Settings → Updates, of any server; built 2026-12-24) upgrades
Blueteeth itself on every server **and client**, one at a time (`service/src/upgrade/fleet.rs`):

- **Each does its own work.** The server whose window it is only passes on `POST /api/v1/upgrade`,
  which carries nothing; each checks, downloads and verifies from its own Update address
  ([releases.md](releases.md)). A server or client takes it only from a server of the cluster it is in,
  never from a client. Passing on `/api/v1/upgrade/all` is refused.
- **The order**: the other servers by name, then the clients by name, then the server whose window it
  is. Servers go first so that clients never run ahead of what manages them; the last one runs the
  job, and its own restart ends it. Each is waited for until it is back and says it is done
  (`upgrade` in the status every member sends): at most 10 minutes out of reach and an hour in all.
- **It stops at the first that fails**, and says which and why. Those after it stay as they are.
- **Skipped, and named**: one that is offline, one on a version from before this (0.7.0 and older:
  upgrade it by hand once), and one that can't upgrade itself.
- An offline one is **not** upgraded later by itself: it would restart, and drop controllers, at a
  moment nobody chose. Press the button again when it is on.
- Different versions run side by side for those minutes, as when upgrading by hand.
- A paused server's links still carry it, so it is upgraded too and stays paused.
- Player numbers stay per server (each runs its own slot table).
- **Quick switching** ([quick-switching.md](quick-switching.md)): buttons on a device that move it, or a
  group, to the next PC. Shared like the other settings; a client asks a server to make the change.

## Where a node lives (decided: optional home)

Each node can have a **home** server (owner, 2026-12-17). With a home set: when the home
server is back, the server holding the node stops beaconing for it and closes its link, so
the node moves home within about 15 s (its devices pause for that long). With no home set, any
server is fine: the node stays with whichever server it reached until that link breaks.

Built (2026-12-17): `settings/nodes/<serial>/home` (a server id, shared), chosen on the Nodes
page ("Home server": Any server, This PC, each server) and passed to the holder like any node
setting. While the home server is connected, every other server leaves the node out of its
beacons, and the one holding it over Wi-Fi closes the link (a USB link stays). If the node
hasn't shown up at home within 30 s (home's status), the others beacon for it again. One that called
them meanwhile was on and couldn't reach its home: whoever gets it keeps it for 10 minutes before
trying again, so a home that can't reach the node never strands it. One that was only off is sent home
as soon as it calls (from the version after 0.9.6; before, it was kept for the 10 minutes too).

**Open, set aside for later (owner, 2026-12-29):** a node that was off for over 30 s can still end up on
another server. Seen three times, with the home server on Wi-Fi and the others still on 0.9.6. The node's
calls to its home don't get through for several seconds after it joins Wi-Fi: firmware 0.17.5 tries every
2 s, and four calls between 9 and 15 s after its start all failed with "can't reach the service"; after a
restart of a few seconds the second call worked. Then it follows another server's beacon, which from 0.9.6
keeps it for 10 minutes.

**Most likely cause (2026-12-29): the servers' clocks were 32 s apart.** The home server's PC was
behind, as its time source was; the one that was ahead was right. A node refuses a beacon dated before the last
one it accepted (`beacon_fresh`), and keeps one date for all servers. After a beacon from the server that is ahead,
its home's are too old for 32 s; the others keep quiet for only 30 s (`HOME_WAIT`), then beacon again. With both
others quiet at once, and the last beacon from a server whose clock is right, the node was home in 12 s. With all
clocks right, a node that was off for about a minute came straight home, though the other two had stopped
keeping quiet (one try).

**Built (2026-12-29), not tried on hardware:** from firmware 0.18.1 a node keeps a date per server, told by its slot
and address (`protocol/tunnel.md` §18), so clocks up to an hour apart don't matter. Each server's status says its
clock (`clock_ms`), and one 10 s or more off is shown on Home and under Network → Servers, and logged.

It doesn't explain the failed calls
at start-up; not checked: whether the home server's PC sees them or
the node's ARP requests at all. Not tried: the new version on the other servers, which should send the node
home as soon as it calls them.

Pairing from any window (owner, 2026-12-17: every window works the same): a search uses every
node of the cluster, or the one picked, whichever server holds it; each server starts its own
nodes' search (passed on like node actions), and sends its own search, pairing and unknown-device
asks with its status every 2 s, so every window shows one list (`merge_pairing`: a device heard on
several servers is one result, `best` over all of them). Pair goes to the server holding the best
node (or the asking one); passkey answers and dismiss go to the server whose pairing is shown. The
picked node is `pairing/search_node`, each server's own. Another server linked in as a node is
never asked to look.

A node on USB has no home server (owner, 2026-12-17): it always stays with the PC it's plugged
into. The choice is greyed out on its page ("Not available for nodes on USB"), and the service
refuses to set one while the node is on USB.

### Rebalance (built 2026-12-30, not tried on hardware)

Asked for by the owner: Wi-Fi nodes without a home server move now and then, while nothing is connected to them.
Off by default (Nodes → Wi-Fi → Rebalance nodes, one setting for the cluster), with "Preview rebalance" there and on the map, and
"Begin rebalance" in the preview. Code:
`service/src/web/rebalance.rs`.

- The server that chooses rooms does it. It counts every minute where each node's devices play and which servers are
  online, off or on, and shares the counts of the last 31 days, so another server can go on with them.
- A server whose only network connection is Wi-Fi is left out while any other can take the node, also if the node's
  devices play there most (owner, 2027-01-01): what a node sends would go through the air twice. Each server says so of
  itself; one with a cable as well counts as wired. One before 0.9.8-dev.103 doesn't say, and counts as wired.
- **The most direct and stable way comes first** (owner, 2027-01-01): the fewest hops over a network and least of them
  over Wi-Fi, for what plays there. What counts after that, and in which order, can be changed
  (`network.rebalance_by`): a server on a cable, where its devices play, which is online more, an even spread.
- Each question keeps only the servers nearly as good as the best: where the node's devices played most (an hour,
  and a fifth of all its play, count as clearly more), which are online more (by a fifth of the time, once a day was
  watched), which has the fewest nodes (by two). A node moves only if its server isn't among them.
- By itself it looks every hour, moves a node after 15 minutes without a device, one at a time, at most once a day,
  and not for a week to a server the node couldn't reach. "Begin rebalance" leaves those waits out, but not a node in use.
- A console's node goes to the server holding the nodes its players' controllers connect through (owner, 2026-12-30),
  only while no device plays on the console. Those nodes follow the console instead only if it has a home server:
  otherwise each would go where the other was. A controller connected straight to the console's node says nothing.
- `GET /api/v1/rebalance` says what it would do and moves nothing. Each of `state.computers.cluster.members` has
  `wifi`: true, false, or null where nobody knows; the map draws its line from that.
- Left alone: nodes on USB, with a home server, or being updated. Clients are never chosen.
- A node moves as to a home server, and is taken back if it doesn't arrive. Nothing moves until every connected
  server has a version that knows this.
- Known limits: a mouse or keyboard that is always connected keeps its node from moving, and a PC that is often off
  gives its nodes up each time.

## Window

- Home: rooms from every node in the cluster; each device says where it plays. A server's
  online state follows its link (fixes the "shows offline while playing" bug: today the state
  comes from the wrong side of the link).
- Nodes: every node, with "Held by <server>", and a warning on any node whose slots are out of
  date; "Remove node…" on a node's page (see "Changing servers and nodes after set-up").
- Network → Servers: every member, online or offline, with its address, link quality and
  slot; "Add a server" (shows the code), "Rename", "Change address", "Leave the cluster",
  "Remove", "New keys", "Lost or compromised". A slot overview shows the 8 slots and which servers share each.
- Settings that can differ per server follow **Change settings for** at the top of the page:
  the whole cluster or one server ("This PC" first). Each such row is marked "Per server" and
  says whose value it shows; "Use the cluster default" clears a server's own.
- Joining steps written as numbered steps that say which server you're on, with the code shown
  large and a countdown.

## Clients

A client is a PC that plays devices and can hold nodes, without managing anything (owner,
2026-12-17; the separate client installer of gui-plan §9).

- **Full functionality for what's on it:** nodes joined to it (plugged in over USB, or held over
  Wi-Fi) work there in full, and devices mapped to it play there with their profiles, player
  numbers, rumble and lights, as on a server.
- **No management:** no settings, pairing, node settings or updates, "Plays on", adding or
  removing servers or clients, slots, or keys. Its window shows status only: which server it's
  joined to, connected or not, its nodes, and which devices are playing on it; plus joining and
  leaving.
- **Joins a server** with a code, the same steps as a server joining (Network → "Join a
  cluster" on the client). It gets the shared state without the secrets it has no use for, and
  servers take from it only what running its own nodes needs (below).
- Servers manage the client's nodes and devices from their windows like any other; requests for
  the client's nodes are forwarded to it as to a server.
- **Decided (defaults the owner was told, 2026-12-17; each can be changed):** a client takes a
  key slot like a server; Wi-Fi nodes fail over to a client when no server is up; one
  installer with a Server/Client choice.

### As built

- **The role** is a file beside the settings (`role`: `client`, else a server), written by
  `blueteeth-service --set-role server|client` and read once as the service starts. It is never
  shared, so no other server can change it. The Windows installer asks (a "Server or client"
  page, defaulting to what the PC was; `/ROLE=client` when silent). On Linux:
  `sudo -u blueteeth HOME=/var/lib/blueteeth blueteeth-service --set-role client`, then
  restart the service.
- **The member item** says `"role": "client"`, so every server knows.
- **What servers take from a client** (`share::client_may_write`): its own member item, still a
  client (it becomes a server again only by leaving and joining with a new code, and the server that
  showed the code writes that); a key slot that is free, disabled or its own and no other member's; a node the cluster doesn't know yet; a pairing made on one of its
  nodes (added or updated, never deleted). Anything else is refused and counted, never applied
  or passed on, and nothing else is asked of a client when catching up.
- **What a client is given** (`share::client_may_read`): everything in the shared table but the
  secrets, and of those only the pairings and the shared Bluetooth identity, which its nodes need to
  connect the devices. Never the sign-in accounts, the MQTT password and id key, the shared slot's
  secret, or a secret item the server doesn't know. This holds for changes sent at once, the index and
  `SHARE_FETCH` alike. A server made a client drops its copies once it knows of a server in the
  cluster; with none, it keeps what is its own.
- **What a client can ask of a server** (`Window::forwarded_by_client`): to identify a device, to answer
  an automation's question, and for a device's signal and diagnosis, without the keys held on it.
  Everything else is refused (403). It can't introduce another PC, open a code for one, ask for new
  keys or show a pop-up. It gets the keys of its own slot, and of the shared slot for a node only it
  holds.
- **The window** (`?demo&client` shows it): Home, Devices, Test, Signal, Network, Log and
  Guide, under a note that the PC is a client; controls are greyed except joining and leaving
  on Network. The service refuses every other change from the window (`client_may_ask`:
  looking, joining, leaving, signing out, identifying a device, and what its tray sends for
  automations: the programs running and the answers to questions), from this PC or another device.
- **Home Assistant:** a client doesn't connect to the broker, also while no server is online.
- **Signing in** with a user name and password doesn't work in a client's own window over the network:
  it doesn't have the accounts.
- **Upgrading Blueteeth on it** is asked for from a server's window ("Upgrading every server"): its
  own window has no button and refuses the request, as every change. It stays a client.
- **Trust.** Whether a joining PC is a client is its own word: a code lets in either, so a PC that
  lies gets all a server gets. Give a code only to a PC you would trust with that. Until it has said
  it's a client, in its first moments in the cluster, it is treated as a server too.
  Once it is a client, the servers hold it to that, whatever program runs there:
  - It **can't** read the secrets above, change settings, accounts or other members, make itself a
    server, have a server do more than listed above, or have a keyboard or mouse nobody approved play
    on another PC unasked ([Devices a node announces](#devices-a-node-announces)).
  - It **can** read every pairing, the shared Bluetooth identity and the settings: enough to pose as a
    paired device, or as a node to one. It can add or replace a pairing, claim a free key slot, learn
    the keys of nodes it holds, and say it holds a node that no server has at the moment. After
    losing one, use Lost or compromised and pair the devices that matter again.
  - A removed client is refused like a removed server.

## Devices a node announces

A node says what is connected to it, and nothing proves it: whoever has a node's link key could announce
a keyboard and type on the PCs. So a device that would be passed through as it is (keyboards, mice,
remotes, and controllers set to "as is") becomes a device of a PC only once somebody has approved it
(`service/src/web/approvals.rs`).

- **What approves it:** pairing it from a window or by MQTT; Allow, when the window asks; being in a
  pairings file that is imported. A pairing the node reports by itself does not, so a device paired with
  the BOOTSEL button or in a node's console is asked about once.
- **Until then it's held:** connected to its node, but no device of any PC. Every server's window asks,
  for as long as it is connected. Allow lets it play; nothing is paired again. Refuse drops it, and it
  stays held, without a question, until the service restarts or it is paired.
- **For what it can do:** the shared item `approved/<address>` says whether the device could type or
  point when it was first seen after the approval (`hid_kind::abilities`, which counts anything unclear
  as both). One that later can do more is asked about again: something else may be using its address.
- **Nobody is asked about what they had.** The first server to run this approves every device the cluster
  knows, once (`approved/since`). A server that joins brings its own approvals. Forgetting a device
  removes its approval; every server takes that as the forget for a device without a bond (a Switch 2
  controller), and tells its own nodes.
- **Not asked about:** a device shown as a controller by its profile, which can't type whatever it says
  of itself; one on a node that is plugged into this PC by its own USB, or on this PC's adapter, playing
  on this PC, since such a node could be a keyboard without us (not a board on a USB-serial chip); and
  one that another server passes on, which that server has asked about. A client's word isn't enough:
  the server its device plays on asks.
- **If the only keyboard is the one held:** a mouse is enough to press Allow. With neither, plug the node
  into the PC by USB, or answer from another server's window or a phone that may sign in. A client's window
  doesn't show the question; a server's does.
- **What it doesn't stop:** a node's keys also open the way to the pairings it is sent, so whoever holds
  them can pose as a keyboard that *is* approved. Something could also take the place of a device while
  it is being paired. Servers of 0.9.4 or earlier ask about nothing, and devices they pass on play.

## Moving from the main/joined model

On the first start of the new service, an existing main and its joined servers become a
cluster: main takes slot 0 (its current node keys and signing key), and each joined server
gets a new slot, pushed to the nodes once they run the slot firmware. Until then they keep
working as main and joined.

As built: nothing runs once for this. Each server publishes its own member item when sharing
starts; a server that held node keys before clusters claims with `since` 0, so main keeps slot
0 and the others move to free slots; the joined computer adopts the cluster's settings, keeping
its per-server values as its own; and each node's holder fills the new slots after its next
`SLOTS`.

## Not in this version

A node linked to two servers at once; more than one hop between servers; discovery of
servers without typing an address.

## Security review (step 8, 2026-12-17)

A read of the whole (links, slots, sharing, joining, passed-on requests). Fixed:

- Cluster requests are answered only from current members; a joining server not caught up
  yet answers `busy`. An introduction code lets in only the member it was made for, and
  `code`/`busy` and `http_answer` count only from the server asked.
- `check` gives a slot's keys only to the member whose status shows it holding that node (the
  holder sends its status just before asking).
- A disabled slot's rule works out the signing fingerprint from `signing` itself; stamps more
  than a day ahead of the local clock are refused; the clock can't overflow.
- Passed-on requests: only the node, device and adapter actions a window passes on, and upgrading (403 otherwise), at
  most 4 at once. Those about a server's own adapters (`/api/v1/adapters`, asked for as
  `/api/v1/computers/<id>/adapters`, from 0.6.1) only from a server of the cluster, never a client:
  using one can install a driver. `/api/v1/upgrade` likewise, as it replaces the program. (Since
  then a client's requests are held to a short list: [Clients](#clients).) Phones can't ask for them on any server. `rotate` from another server at most once per 10 minutes.
- Never shared: `advanced/firmware_file`, `advanced/window_files` and `mqtt/ca_file` (paths another server could
  point at its own image or certificate authority). A node's home must be a current member.

Known and kept:

- Every member can get every slot's link key for a node it holds (`check`; a client only its own
  and the shared slot's), and holds the
  pairings and the shared Bluetooth identity. A lost or compromised server therefore makes
  every member make new keys, and the window says to pair controllers again if it was stolen.
- Members are trusted with each other's per-server settings (update address) and with the
  cluster's MQTT setup, its password included (servers only); updates are still signature-checked.
- Wrong join codes from anyone on the network can trip the overall lockout, blocking joins
  and introductions for its duration.

## Asked for next (owner, 2026-12-17)

- **How each node reaches this PC, for clusters.** The window's section on how nodes reach this
  PC shows each node's links to every server (slot, USB or Wi-Fi, which server holds it).
- **Down is quiet (built 2026-12-17).** A server or node going away (a laptop closed, a PC
  asleep) is a quiet status line and a dot, never a large notice or a pop-up; laptops come and
  go. The tray never notifies about it; notifications are off by default, by kind.
- **Addresses that change (built 2026-12-17).** Nodes find servers by the signed beacons. A
  server's link to another tries, in order, where it last got through, then the other's name by
  DNS, then `<name>.local` by mDNS (Windows' own name lookup answers `.local`, so no new crate),
  each looked up as it's tried; whatever answers is kept. A server that changes address and dials
  in is followed too (`note_incoming`). Not done: learning a server's address from beacons (they
  go to nodes; servers don't listen for them), which the two ways above make unneeded.
- **Servers' addresses editable (built 2026-12-17).** Each server's "⋯" menu on the Network page
  has Change address…: an IP address or host name, with `:port` or not, for how this PC reaches
  it (`POST /api/v1/computers/<id>/address`, kept in `computers.json`); empty goes back to
  automatic. It's this server's own, not shared: each server may reach another differently. The
  same menu holds New keys, Remove… and Lost or compromised… (Leave the cluster… on this PC's
  row).

## Changing servers and nodes after set-up (owner, 2026-12-23)

The owner's words: "make sure that it's possible to remove and edit servers and nodes and all
their parameters (hostname/ip, name, etc) even after setting them up", and "removing a node while
paired causes some confusion".

### Server names (built 2026-12-23)

- **Rename…** is in each server's "⋯" menu on the Network page, for this PC and the others (not on
  a client; disabled with "Only on this PC" from a phone, like the other entries). It is also
  `POST /api/v1/computers/<id>/name` `{"name"}`. 1 to 64 characters after trimming, no control or
  invisible ones (zero width, direction and joining marks, no-break and other white space but a
  plain space), and not another server's name, shown or host (case aside). An empty name goes back
  to the host name.
- It is the shared item `server_names/<id>` (a JSON string), **not** a field of the member item
  and not a per-server setting: the member item is only ever written by its own server, so a
  server that is off couldn't be renamed from another's window, and a per-server field would
  have a cluster default that makes no sense for a name. Any server can write any member's item;
  an offline server takes it up when its link is back, like every shared item. A client may not
  write it (`client_may_write` lets clients write only their own member item, slots, nodes and
  pairings). Servers before this one keep the item and pass it on unused.
- **The network name stays apart.** The host name is what the others find a server by: a link
  tries where it last got through, then the name by DNS, then `<name>.local` (see "Addresses that
  change" above). So `Inner::name`, `Peer::name` (what `dial_order` gets), the member item's
  `name` and the join exchange's name are always the host name, and a given name is only added at
  the places a person reads it: `name_of`, `display_name`, `cluster_json`, `json` (`name`, with
  `host_name` beside it, which the window uses for the join card's "type this PC's name" and the
  `.local` text), `remote_status`'s names (Held by…), `last_seen`'s server, the slots' server
  lists and the server Home Assistant is connected through. Certificates and
  the join code card use the host name (`host_name()`).
- A server keeps its own given name in `computers.json` as well. A server that joins a cluster
  drops its own items, so a name given before is given again to the cluster by
  `Computers::keep_own_name` once it has caught up; a name the table has (set from anywhere, or
  reset by a deleted item) wins over the local copy.

### Removing a node (built 2026-12-23)

- **Remove node…** is at the foot of a node's settings on the Nodes page, for online and offline
  nodes, with a confirmation in place that says: devices connected through it disconnect now (by
  name), their pairings are kept and they work through the other nodes, it leaves every server's
  list and settings, and to use it again it has to be plugged into a PC by USB once. A PC's own
  adapter (software node) isn't offered this: the page points to Stop using / Give back under
  Adapters. `POST /api/v1/nodes/<serial>/forget` (administrators only from phones, like every node
  change; not from a client's window).
- **From any server's window.** It is passed on to the server holding the node, like the other node
  actions (`passed_on_about`); a node nobody holds is removed from the server asked. After the
  holder answers, the server asked does its own part too, so it doesn't wait for the marker.
- **A node on Wi-Fi** has its session ended first the normal way: the stop flag of its entry in
  the service's active nodes (`wire_node_stopper`), so its devices are released or handed over
  exactly as when a node goes off; the removal waits (5 s) for the session to end.
- **A node on USB is refused**: "Unplug the node from its PC first". While it is plugged in it
  stays connected and would appear again at once (a removal that doesn't hold is worse than one
  that says why not), and refusing leaves nothing to undo. The window's button is disabled with
  the same words.
- **What it does**, on the server that holds it (or the one asked): the node's session ends; its
  entry in the window and its settings entry `[nodes.<serial>]` (and the Pair page's choice of it)
  go; its key files go (`KeyStore::forget`: `.key`, `.old`, `.v2`, `.setup`, and the `.usb` note
  below); its item `nodes/<serial>` is deleted, which takes its `last` with it, and it is taken
  out of the other servers' last statuses so no window shows it for the seconds before their next
  one. The settings entry goes everywhere by the settings sharing itself. Nodes this server
  removed are kept out of the list for 10 s, so a status made a moment earlier doesn't put the
  node back.
- **Every other server does its own part** when it sees the deleted marker for `nodes/<serial>`
  (every second, also one that was off at the time and sees it when its link is back): it ends a
  Wi-Fi session of the node if it has one, takes the node off its window and settings, and
  deletes its own key files. The shared key slot stops covering the node by itself (it follows the
  known nodes). A node still in reach over Wi-Fi may link to a server that hasn't seen the marker
  yet: that doesn't bring it back, only a USB cable does, and the server ends that session.
- **The rule for a marker** (`computers::removal`): a server follows a marker only if the node isn't
  connected to it by USB (or its own adapter) now, and the marker is newer than the last time that
  server had the node on USB. That time is the `node-<serial>.usb` note (Unix ms), written when a
  node connects by USB and when it stops, and for a key from before the note the time of its
  setup note. So a node removed, then plugged in again by USB and set up afresh, never loses its
  new key to the old marker, even on a server that hadn't seen the marker yet; and a node that is
  plugged in anywhere puts itself back in the cluster's list (`remember_nodes` writes the item
  again at once, newer than the marker), which is also why the removal of a node that is on USB
  elsewhere is refused. A live item newer than the marker means nobody deletes anything. Each
  marker is followed once. Clocks of the servers are taken as roughly right (a few seconds):
  that is how the stamps and the note are compared.
- **Known limit:** a server that was off through both the removal and the node's setting up again
  never sees the marker, and keeps the key it had; the node's next link with it uses the keys the
  cluster fills (slots) as usual, and that old key is replaced when the node is next set up there.

### Window: the other parameters

Servers: name (Rename…), address (Change address…), key slot (New keys), per-server settings (the
Settings pages' **Change settings for**), membership (Remove…, Lost or compromised…, Leave the
cluster…). A server's host name and id are the computer's own. Nodes: name, signal correction,
home server, maximum devices, status light, light type, transmit power, status page, Bluetooth,
Wi-Fi network, firmware, shared identity, and now removal. A node's serial, board and its USB
vendor and product ids are its hardware's, not settings.

## Build order

1. Firmware: slot record, link version 3, beacon version 2, signed updates by slot, slot
   messages; host tests with vectors; both boards built and measured.
2. Service: slot table and keys, link version 3, beacons per slot; old nodes still on slot 0.
3. Sharing: the item table, stamps, `shared.json`, live changes, catch-up, deletions, the
   move from today's files; tests with three services in one process.
4. Symmetric links between servers: both sides send devices; one hop; routing from any
   holder.
5. Joining with slots, removing, rotating, compromised; failover tested with a real Wi-Fi node
   by switching its holder off.
6. Window: cluster-wide views, requests forwarded to holders, joining steps, slot overview, the
   offline fix.
7. Migration from main/joined; node homes.
8. Security review of the whole (link v3, slot changes, join, forwarded requests).
