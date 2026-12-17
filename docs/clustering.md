# Blueteeth clusters — design (2026-12-17), draft for the owner

**Status: design, owner's choices made 2026-12-17 (below); nothing built.** Replaces the main/joined model of
`docs/multi-computer.md` (built 2026-12-16) with true peers, as the owner chose on 2026-12-17:
any computer can hold nodes, every computer's window manages everything, and when a computer
goes away the others carry on without it. Also in scope: clearer joining steps, and the bug
where a joined computer shows offline on Home while devices play on it (gui-plan §9).

## What changes for the owner

- Computers join a **cluster**. There is no main: every computer in it is equal.
- Any computer's window shows every node, device and computer in the cluster, and can change
  anything: names, settings, where each device plays, pairing, node updates.
- A Wi-Fi node is linked to one computer at a time (its **holder**). If that computer goes
  off, the node moves to another one by itself within about 15 s, and its devices carry on.
  A USB node is held by the computer it's plugged into.
- Devices still play wherever their "Plays on" setting says, whichever computer holds their
  node.

## The key idea: nodes already fail over, if every computer has their keys

Nothing new is needed in the firmware:

- A node proves itself with its 32-byte node key (`protocol/tunnel.md` §8) and only follows a
  beacon tagged with that key (§18). A node whose link has been down for 10 s takes the
  freshest valid beacon and connects to the address in it.
- So every computer in the cluster keeps **every node key** and sends beacons for all of them.
  When a node's holder goes away, the node hears the others' beacons and connects to one.
- A connected node ignores beacons, so a working node never moves.
- Beacons must have a timestamp no older than the last one the node took. Computers' clocks
  should agree within a few seconds (Windows and Linux keep time over the internet by default).
  A computer whose clock is behind is only ignored until it catches up; it can't take a node.

## Membership and trust

- **Cluster secrets**, kept by every member in its secrets folder and copied to new members:
  node keys, the bonds master copy, the shared Bluetooth address and its keys, and per-pair
  link keys between computers.
- **Joining** reuses the join exchange of §19.1 (100-bit one-use code, X25519, proofs), made
  symmetric, with clearer steps in the window:
  1. On **any computer already in the cluster**: Network → Computers → "Add a computer"
     shows a code.
  2. On the **new computer**: Network → "Join a cluster", type the code and that computer's
     address.
  3. The new computer gets a fresh link key with every member, and a copy of the cluster's
     secrets and settings. It can leave the cluster later, and any member can remove it.
- Removing a computer deletes its link keys everywhere. It still has copies of the node keys,
  so the window offers to give every node a new key (needs each node on USB once, as today's
  `NET_SETUP`) and says so plainly.
- Security cost of true peers, accepted by the owner (2026-12-17): **every member holds every
  secret**, so taking over any one computer gives the whole cluster. That is the price of "any
  computer can take over"; today only the main has them.

## Links between computers

- Every pair of computers keeps one link, the existing computer link (§19.2, link version 2,
  ChaCha20-Poly1305), now both ways. Each side can send devices to the other (today only main
  can).
- A device's reports go from its node's holder straight to the computer it plays on; outputs
  (rumble, lights) come back the same way. No chains: at most one hop between computers.
- New service-only messages on that link carry the shared state (below) and forward requests
  from one window to the computer that holds the node.

## Shared state

- Settings (the whole settings file: device names, "Plays on", profiles, rooms, node names and
  settings), the bonds master copy and the cluster's member list are shared by every member.
- Each change carries a time and the id of the computer that made it. When two computers
  change the same item, the newer change wins; on a tie the higher computer id wins. Different
  items never conflict.
- A computer that was off catches up from the others when it comes back. A cluster split in
  two (a network fault) keeps working on both sides and merges by the same rule when it heals.
- Per-computer items stay local: the window's port, the "Phone access" setting, autostart,
  logs, and the computer's own USB/IP state.

## Managing from any window

- Any window can change any shared setting; it's saved there and sent to the others.
- Actions on a node (pair, Bluetooth on/off, node settings, reconnect, update, flash over
  USB) go to the node's holder, which runs them; the window shows the result as today.
- Player numbers stay per computer (each runs its own slot table).

## Signing node updates (decided: shared)

The nodes trust one signing key, built into their firmware. The owner chose (2026-12-17) to
**share it with every member**, like the other cluster secrets, so any computer can update
nodes on its own. Cost, accepted: any member taken over can sign firmware the nodes accept.
The key is copied to a new member when it joins; a member that leaves or is removed keeps its
copy, so the window says that a new key means rebuilding the firmware and flashing every node
over USB once.

## Where a node lives (decided: optional home)

Each node can have a **home** computer (owner, 2026-12-17). With a home set: when the home
computer is back, the computer holding the node stops beaconing for it and closes its link, so
the node moves home within about 15 s (its devices pause for that long). With no home set, any
computer is fine: the node stays with whichever computer it reached until that link breaks.

## Window

- Home: rooms from every node in the cluster; each device says where it plays. A computer's
  online state follows its link (fixes the "shows offline while playing" bug: today the state
  comes from the wrong side of the link).
- Nodes: every node, with "Held by <computer>".
- Network → Computers: every member, online or offline, with its address and link quality;
  "Add a computer" (shows the code), "Leave the cluster", "Remove".
- Joining steps written as numbered steps that say which computer you're on, with the code
  shown large and a countdown.

## Moving from the main/joined model

On the first start of the new service, an existing main and its joined computers become a
cluster: main sends the joined computers its secrets and settings over their existing link
(already authenticated). Until both run the new service they keep working as main and joined.

## Not in this version

A node linked to two computers at once; more than one hop between computers; discovery of
computers without typing an address; the separate client installer (later, gui-plan §9; a
client would be a member that holds no nodes and shows a smaller window).

## Build order

1. Shared state: change records, merge rule, catch-up; tests with three services in one
   process.
2. Symmetric links: both sides send devices; one hop; routing from any holder.
3. Secrets in the cluster: joining v3 (copies secrets), every member beacons for every node,
   node failover tested with a real Wi-Fi node by switching its holder off.
4. Window: cluster-wide views, requests forwarded to holders, joining steps, the offline fix.
5. Migration from main/joined; the signing key shared with members; node homes.
6. Security review of the whole (join v3, secrets copy, forwarded requests).
