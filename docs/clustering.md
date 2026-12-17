# Blueteeth clusters — design (2026-12-17), draft for the owner

**Status: design, rewritten 2026-12-17 around key slots at the owner's request; 8 slots and
single-computer slot changes approved; nothing built.** Replaces the main/joined model of `docs/multi-computer.md` (built
2026-12-16) with true peers, as the owner chose on 2026-12-17: any computer can hold nodes,
every computer's window manages everything, and when a computer goes away the others carry on
without it. Also in scope: clearer joining steps, and the bug where a joined computer shows
offline on Home while devices play on it (gui-plan §9).

## What changes for the owner

- Computers join a **cluster**. There is no main: every computer in it is equal.
- Any computer's window shows every node, device and computer in the cluster, and can change
  anything: names, settings, where each device plays, pairing, node updates.
- A Wi-Fi node is linked to one computer at a time (its **holder**). If that computer goes
  off, the node moves to another one by itself within about 15 s, and its devices carry on.
  A USB node is held by the computer it's plugged into.
- Devices still play wherever their "Plays on" setting says, whichever computer holds their
  node.
- A computer that's lost or compromised is switched off for every node from any other
  computer's window, with no USB flashing and no firmware rebuild.

## Key slots

Each node keeps a small, fixed number of **key slots**: **8** (owner, 2026-12-17: up to a fixed
number of keys, so nodes aren't loaded too heavily; 8 approved the same day). The cluster has the same 8
slots. Each slot is either **empty**, **in use** or **disabled**.

- **What a slot holds, cluster side:** a 32-byte **slot secret** and an ECDSA P-256 **signing
  key**. A computer is given one slot; it keeps that slot's secret and signing key and nothing
  of the other slots.
- **What a slot holds, on a node:** the node's **link key for that slot**,
  HMAC-SHA256(slot secret, `blueteeth node key` ‖ node serial), and the slot's **signing public
  key** (65 bytes). Per node, so a link key read out of one node opens no other node. About
  100 bytes a slot, 800 bytes for all 8, in the same flash record as today's key.
- **More computers than slots:** computers **share a slot** (the owner's rule). The cluster
  gives a new computer an empty slot while there is one, and after that the slot with the
  fewest computers. Slot-mates hold the same secret and signing key.
- **Why it works for revoking (the owner's point):** a compromised slot is disabled on every
  node by computers on *other* slots, which still reach every node. The computers that shared
  the disabled slot are then **rotated**: given a fresh secret and signing key in a free slot
  (or the same slot number, refilled), which the others push to every node.
- **First slot:** a node's first key comes over USB as today (`NET_SETUP`), into slot 0. The
  signing key built into the firmware is slot 0's at first. The node's current key and the PC's
  current signing key become slot 0 when it updates to the slot firmware, so nothing is set up
  again.

## Changing a node's slots: any computer in use (decided)

The owner chose (2026-12-17) that **any computer on a slot in use can add, replace or disable a
node's slots on its own**, over its link or over USB. A two-computer cluster is expected to be
common, and it must never lock itself out: with one computer down or lost, the other can still
manage every slot.

- A slot can't be refilled by a computer on a disabled slot: a disabled slot takes part in
  nothing.
- **Risk, accepted for now:** a computer that is taken over could disable every other slot and
  keep the nodes. Recovery: plug each node into a healthy computer over USB once (USB always
  wins, as `NET_SETUP` does today), which can re-enable or refill every slot. The window says
  this on the "Lost or compromised" action.
- Each node logs every slot change with the slot that made it, and the window shows the last
  change per node, so an unexpected one is visible.
- **Held off, not dropped:** requiring two slots to agree on a change (with a fallback for
  one- and two-computer clusters) can be added later without changing the slot record; the
  message already says which slot proposed it.
- A node holding a link to a revoked computer learns of the change only when that link drops
  (it can't hear the others while linked). The cluster remembers disabled slots and tells every
  node as soon as it connects to a healthy computer; the window shows any node that hasn't heard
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
- **Old firmware:** a node still on single-key firmware only talks to slot 0's computers; the
  window says it needs the update before the rest of the cluster can reach it.
- Flash and RAM: about 1 KB of flash for the record, a few hundred bytes of RAM; both boards
  have room (to be measured on the ESP32 with Wi-Fi and Bluetooth on, given Fix 1's tight
  memory).

## Membership and trust

- **What every member holds:** its own slot's secret and signing key, the per-pair link keys
  to each other member, and the cluster's shared data: the bonds master copy and the shared
  Bluetooth address with its keys (every node needs these to recognise devices, so every
  computer sees them; they're Bluetooth secrets, not keys that control nodes).
- **What no member holds:** another slot's secret or signing key.
- **Joining** reuses the join exchange of §19.1 (100-bit one-use code, X25519, proofs), with
  clearer steps in the window:
  1. On **any computer already in the cluster**: Network → Computers → "Add a computer"
     shows a code.
  2. On the **new computer**: Network → "Join a cluster", type the code and that computer's
     address.
  3. The new computer gets a link key with every member, a slot (a new one, or shared), and
     the cluster's settings and shared data. For a new slot, the member it joined through pushes
     it to every node (others do it for nodes that member can't reach).
- **Removing a computer:** from any other window. Its links are dropped everywhere. If it had a
  slot of its own, the slot is disabled on every node. If it shared a slot, that slot is
  disabled and its slot-mates are rotated to a fresh one.
- **Compromised:** the same as removing, from the window's "This computer was lost or
  compromised" action, which also rotates every slot-mate at once.
- **Rotating** any slot on demand (Network → Computers → a computer → "New keys"), for routine
  key changes.

## Links between computers

- Every pair of computers keeps one link, the existing computer link (§19.2, link version 2,
  ChaCha20-Poly1305), now both ways. Each side can send devices to the other (today only main
  can).
- A device's reports go from its node's holder straight to the computer it plays on; outputs
  (rumble, lights) come back the same way. No chains: at most one hop between computers.
- New service-only messages on that link carry the shared state (below) and forward requests from
  one window to the computer that holds a node.

## Shared state

- Settings (the whole settings file: device names, "Plays on", profiles, rooms, node names and
  settings), the bonds master copy, the member list and the slot table (who has which slot,
  which are disabled; no secrets) are shared by every member.
- Each change carries a time and the id of the computer that made it. When two computers change
  the same item, the newer change wins; on a tie the higher computer id wins. Different items
  never conflict. One exception: a
  disabled slot stays disabled whatever arrives later, until it is refilled with new keys.
- A computer that was off catches up from the others when it comes back. A cluster split in
  two (a network fault) keeps working on both sides and merges by the same rule when it heals.
- **Per-computer settings: a shared default, overridable per computer** (owner,
  2026-12-17). Settings that can differ between computers (the window's port, "Phone access",
  starting with the computer, and any other setting that is about one computer rather than the
  cluster) have one **cluster default**, shared like everything else. Each computer can **enter
  its own value** to override the default; **clearing the field** goes back to the default. A
  change to the default reaches every computer that hasn't overridden it.
  - Stored as the default plus, per computer, an optional override: the effective value is the
    override if set, else the default. Both are shared, so any window can see and change any
    computer's overrides.
  - A computer applies only its own effective values (a window port change takes effect on
    that computer only, and only if the port is free there; if not, it keeps its current port
    and the window says why).
- Not settings, so never shared: logs and the computer's own USB/IP state.

## Managing from any window

- Any window can change any shared setting; it's saved there and sent to the others.
- Actions on a node (pair, Bluetooth on/off, node settings, reconnect, update, flash over USB)
  go to the node's holder, which runs them; the window shows the result as today.
- Updates: any computer signs with its own slot's signing key.
- Player numbers stay per computer (each runs its own slot table).

## Where a node lives (decided: optional home)

Each node can have a **home** computer (owner, 2026-12-17). With a home set: when the home
computer is back, the computer holding the node stops beaconing for it and closes its link, so
the node moves home within about 15 s (its devices pause for that long). With no home set, any
computer is fine: the node stays with whichever computer it reached until that link breaks.

## Window

- Home: rooms from every node in the cluster; each device says where it plays. A computer's
  online state follows its link (fixes the "shows offline while playing" bug: today the state
  comes from the wrong side of the link).
- Nodes: every node, with "Held by <computer>", and a warning on any node whose slots are out of
  date.
- Network → Computers: every member, online or offline, with its address, link quality and
  slot; "Add a computer" (shows the code), "Leave the cluster", "Remove", "New keys", "Lost or
  compromised". A slot overview shows the 8 slots and which computers share each.
- Settings that can differ per computer show the cluster default, and under it a field per
  computer ("This PC" first): empty means "uses the default", shown as the default greyed out;
  typing a value overrides it; clearing it returns to the default. A small mark shows which
  computers override.
- Joining steps written as numbered steps that say which computer you're on, with the code shown
  large and a countdown.

## Moving from the main/joined model

On the first start of the new service, an existing main and its joined computers become a
cluster: main takes slot 0 (its current node keys and signing key), and each joined computer
gets a new slot, pushed to the nodes once they run the slot firmware. Until then they keep
working as main and joined.

## Not in this version

A node linked to two computers at once; more than one hop between computers; discovery of
computers without typing an address; the separate client installer (later, gui-plan §9; a
client would be a member that holds no nodes and shows a smaller window).

## Build order

1. Firmware: slot record, link version 3, beacon version 2, signed updates by slot, slot
   messages; host tests with vectors; both boards built and measured.
2. Service: slot table and keys, link version 3, beacons per slot; old nodes still on slot 0.
3. Shared state: change records, merge rule, catch-up; tests with three services in one
   process.
4. Symmetric links between computers: both sides send devices; one hop; routing from any
   holder.
5. Joining with slots, removing, rotating, compromised; failover tested with a real Wi-Fi node
   by switching its holder off.
6. Window: cluster-wide views, requests forwarded to holders, joining steps, slot overview, the
   offline fix.
7. Migration from main/joined; node homes.
8. Security review of the whole (link v3, slot changes, join, forwarded requests).
