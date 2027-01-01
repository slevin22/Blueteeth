# Several Blueteeth computers — design (2026-12-16), built 2026-12-16

**Superseded:** servers in a cluster are equals now, so there is no main computer: see
[clustering.md](clustering.md). Kept for the message formats and the reasoning.

**Status: built** (service: `service/cluster/src/computers/`, `service/src/web/computers.rs`, routing in
`service/src/bin/blueteeth-service/routing.rs`; window: Network → Blueteeth computers, Devices → Plays on, Home;
wire format: `protocol/tunnel.md` §19). The design below is kept as written; what changed while
building it is in [As built](#as-built) at the end.

Goal (gui-plan to-do): a second PC running Blueteeth can join, and each device is routed to a
chosen computer — one controller to the living-room PC, another to the desk PC — through the
same nodes.

## The idea: the main computer is a node to the others

One computer is **main**: the nodes are set up with it (their Wi-Fi key and address, §8 of
`protocol/tunnel.md`) and it owns every node link, as today. Another computer is **joined**:
it runs the same service, with no nodes of its own needed.

The main service connects to each joined computer **as if it were a node**, using the existing
Wi-Fi tunnel (hello, HMAC session keys, ChaCha20-Poly1305 records, §8) to the joined
computer's existing listener (port 47130). Over that link it speaks the ordinary tunnel
protocol: `HELLO` with its own 16-character "serial" (`RC` + 14 hex of a random id), then
`DEV_CONNECTED` / reports / `DEV_GONE` for the devices routed there; the joined computer's
output reports (rumble, lights, subcommands) come back and the main service forwards them to
the real node. The joined computer presents devices with all its existing code: profiles,
Joy-Con pairs, player numbers, USB/IP. Nothing new in firmware.

Why not plain USB/IP across the LAN: it is unencrypted and unauthenticated, needs the
usbip client pointed at another host, and would bypass profiles on the joined PC.

## Joining (trust)

No new crates: the existing link already authenticates by a shared 32-byte key per "serial".

1. On the **joined** computer's window: Network → "Join another Blueteeth computer" shows a
   **join code**: 20 base32 characters (100 bits) plus its address, e.g.
   `KQ7M-2XPA-9RTV-HC4D-W8NB @ 192.168.1.50`, valid 10 minutes, one use.
2. On the **main** computer's window: Network → "Add a server", type the code (and the
   address if discovery is off).
3. Main connects to the joined computer's 47130 with a `PEER_JOIN` exchange sealed by a key
   HMAC-SHA256(join code, "blueteeth join" ‖ nonces): main sends its 32-byte random link key and
   its id; the joined computer stores it under that id in its secrets folder (same place as
   node keys) and answers with its name. From then on main connects like a node with that key.
4. Either side can remove the other (deletes the key); a wrong code three times locks joining
   for 10 minutes. Codes and keys are never logged or shown again after joining.

## Routing

- Device setting `computer`: `"default"` or a computer id. Global setting
  `computers.default`: `this` or a joined computer id. Shown on the Devices page as
  "Plays on: This PC / Desk PC" and on Home per device.
- Applies at once: changing it presents the device on the new computer and removes it here
  (uses the existing "rebuild affected devices" path).
- A Joy-Con pair plays where its right half's setting says (pairs never split across computers).
- Player numbers are per computer (each runs its own slot table).

## When the chosen computer is away

Setting `computers.when_away`: **fall back to this PC** (default) or **wait**. Away = the link
to it is down for longer than the device grace period. Fall back presents the device on main
until the joined computer is back, then moves it (only between game sessions? no — at once, with
a notification, since there's no way to know). Wait keeps the device connected to the node but
presented nowhere.

## Window

- Network page: "Computers" panel: this PC (main/joined, name), joined computers with state
  (connected, latency, devices playing there), Add / Remove, Join another.
- Joined computer's window: shows that it is joined to <main>, its devices are read-only in
  the main's terms (routing is chosen on main), its own settings still work (profiles, player
  numbers).

## Not in v1

Several mains sharing nodes; a node talking to two services; moving the main role; discovery by
mDNS (address typed or remembered; `network.discovery` stays manual).

## Build order

1. Service: `PEER_JOIN` codec + join code (joined side: code issuing, key store; main side:
   add computer). Tests with the §8 vectors style.
2. Main: per-joined-computer outgoing link task that behaves as a node (hello, sync, ping,
   device stream), reconnecting.
3. Routing setting + rebuild; outputs back to the real node; away handling.
4. Window: Computers panel, device "Plays on", demo mode.
5. Tests: two services in one test process over loopback.

## As built

What differs from the design above, and the decisions made while building it:

- **Join wire format** (`protocol/tunnel.md` §19.1): main opens a TCP connection to the joined
  computer's node port and sends magic `RMBJ` (not the nodes' `RMBA`), so one listener serves
  both. Both sides send a 16-byte nonce and prove the code with HMAC-SHA256(code, label ‖ main
  nonce ‖ joined nonce), main first (labels `blueteeth join main` / `blueteeth join joined`); the
  joined side checks main's proof in constant time before answering. Main's offer (its id, a
  fresh 32-byte link key, its name) and the joined side's answer (its id and name) then go as
  one ChaCha20-Poly1305 record each, under keys HMAC(code, "blueteeth join m2j"/"j2m" ‖ nonces).
  Test vectors are in §19.3 and in `computers/join.rs`'s tests.
- **Forward secrecy (join version 2, 2026-12-16):** each side also sends an ephemeral X25519
  public key with its nonce; the proofs cover both public keys (labels `blueteeth join v2 …`) and
  the sealing keys also take the X25519 shared secret, so a join code that leaks later doesn't
  open a recorded join. Version 1 joins are refused. Main's links to joined computers use link
  version 2 (§8, ephemeral X25519 per connection) and the joined computer refuses version 1
  from a computer id.
- **The code is spent** as soon as main's proof checks out, so it's single use even if the rest
  fails. A wrong proof counts; the third locks joining for 10 minutes and cancels any open code.
  Before proofs, the joined side says only "no code" or "locked" (a status byte).
- **Keys**: the joined computer keeps the link key as an ordinary node key for main's id
  (`node-RC….key`), so main is exactly a node to it. Main keeps it as `computer-RC….key`, never
  as a node key, so a joined computer can't connect back to main as a node. The list of joined
  computers and mains is `computers.json` in the same secrets folder.
- **Ids**: each computer makes one id (`RC` + 14 hex) the first time and keeps it.
- **Main as a node** (§19.2): it says firmware 0.11.11 and 32 devices; answers PING and SYNC
  (re-sending `DEV_CONNECTED` for every device there after the fence); measures the round trip
  with its own PINGs. From the joined computer it accepts only `OUTPUT_REPORT` / `GET_REPORT` for
  devices routed there, and `DEV_DROP` for their addresses; anything else gets `ERROR`
  (refused) and is never sent to a node. Device data never comes back from a joined computer.
- **The joined side treats main as a node**, with these limits: no pairing, bonds, node settings
  or firmware updates are offered to or asked of it, and its devices are never routed on again
  (no chains). A console on one of the joined side's nodes is the exception: a controller set to it plays there
  (docs/console-usb-plan.md). `NET_SETUP` and `WIFI_SETUP` are sent only over USB links (checked:
  `net_setup_for` needs a USB node, and the Wi-Fi setup route refuses non-USB nodes), so a
  computer link never gets them.
- **Listener**: a computer used by a main, or showing a join code, listens on the node port even
  with "Allow nodes over Wi-Fi" off; Wi-Fi *nodes* are still refused then. No discovery beacons
  unless Wi-Fi nodes are on.
- **Routing**: the setting is checked whenever a device connects and whenever settings or a
  computer's link change (the presentation epoch and the hub's own epoch). A device that moves
  is told gone on its old computer (`DEV_DISCONNECTED` reason 0x16 when it leaves a joined
  computer, 0x08 when the node itself lost it) and presented on the new one. Within the grace
  period a joined computer's devices stay routed to it (its link coming back re-sends them).
- **Joy-Con pairs**: a Joy-Con (L) in pair mode plays where its chosen partner says, else where
  the right half it's paired with says, else where the right Joy-Con that connected last says.
- **Window**: the join code shows only in the page that asked for it, once, with a countdown; the
  state shows only that a code is open and for how long. Main's link shows on the joined
  computer's Home as a room named after main ("Blueteeth computer"), and nowhere among nodes
  (Nodes, Firmware, Pair, Network's node list).
- **Address**: typed as an IP address (port optional); no discovery of computers in v1.
- **Joining runs in the window's request** (a few seconds at most: 5 s per step).

Security notes (for the review): codes are 100 bits from the OS random source, compared with
HMAC verify (constant time), expire after 10 minutes, are single use, and three wrong proofs
from one address lock joining for that address for 10 minutes (twenty from all addresses lock
it for everyone and void the code). Neither codes nor keys are logged or returned by the API after the
code is first shown. Residual risks: anyone on the LAN with many addresses can lock joining
for 10 minutes with twenty bad tries, or learn whether a code is open; key files are protected like node keys (the
secrets folder's permissions); a joined computer can send any number of outputs for the
devices routed to it (as a node's own PC could).
