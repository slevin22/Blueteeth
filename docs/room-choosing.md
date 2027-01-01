# Choosing a room (signal-based arbitration)

Owner request, 2026-12-16: every node's gauge on the Signal page should show the signal it
hears, and a device should connect to the node that hears it best. Design: `docs/plan.md`
§3.4. These are the design notes; the messages, settings keys and the node's exact behaviour
are in `protocol/tunnel.md` §14 (firmware 0.11).

## What changes

- **LE devices (Xbox controllers, most keyboards and mice, Joy-Con 2):** while the service is
  connected, a node no longer connects to a bonded device on its own when it hears it
  advertise. It reports `ADV_SEEN`; the service collects reports from all nodes for a short
  window, picks the best node and sends `CONNECT` to that node only.
- **Classic devices (DualSense, DS4, Switch Pro, Joy-Con 1):** they page the shared address
  and whichever node answers first wins. The node then checks the link's signal for about
  1.5 s; if it's too weak it disconnects, reports `LINK_WEAK`, and refuses that device for
  10 s so the next attempt reaches another node. After 10 s any node may accept again, so a
  device is never locked out.
- **Without the service** (no SYNC yet, or the link dropped): first come, first served, as
  today, with the Classic weak-link drop still active.
- **Signal for every node:** `ADV_SEEN` readings also go into the Signal page's history, so
  every node that hears a device advertise shows it on its gauge (for the seconds before it
  connects). Once connected, only the connected node hears it (`LINK_QUALITY`, §11).

## Messages

Moved to `protocol/tunnel.md` §14: `ARBITRATION` (0x40), `ADV_SEEN` (0x41), `CONNECT`
(0x42), `CONNECT_FAILED` (0x43), `LINK_WEAK` (0x44) and `HANDOFF` (0x45), plus node settings
keys 0x04–0x08 (weak link below, refuse for, hand off below, hand off after, cooldown).
In short: `ADV_SEEN` only for bonded devices, at most one per 100 ms per device, mode 1 only;
`CONNECT` → connected within 5 s or `CONNECT_FAILED` 1; the Classic check runs only on new
connections, never mid-session.

## Service rules

- Collect `ADV_SEEN` from the first report of a burst, then pick: as soon as every node that
  could take the device has reported it (firmware 0.11, Bluetooth on, under its device limit,
  not refusing it), otherwise after 150 ms (configurable 50–500 ms). A device may advertise
  for under half a second per press, so waiting longer than needed costs connections. Use the average of each node's readings in the window, plus that node's
  "signal correction for this spot" (Nodes page).
- **Only weak readings when the window ends** (best below `weak_wait_dbm`, default −75, after corrections, while a node
  that could take the device hasn't reported): wait up to `weak_wait_ms` more (0–3000, default 1500; 0: off), and decide at once when a
  node hears it that well or better or all have reported. A node may miss a few adverts, more so
  while it serves other devices, and a far node then won as "the only one" (seen 2026-12-25: a
  controller beside a busy adapter node went to a Pico rooms away). If a choice made that late
  times out and no other node heard the device meanwhile, its next presses use the usual window
  for 30 s, as it may advertise only briefly. Not while a node chosen by hand is waited for.
- A server that is sent `adv` while another chooses for its own nodes decides for the senders'
  nodes only: two servers that reach it may not reach each other.
- In a cluster one server chooses for every node. It waits for the other servers' nodes too, by the
  status they send, also when those haven't reported for a while.
- Prefer the node the device used last unless another is better by the margin (default
  6 dB, configurable 0–20 dB). Ties go to the last node, then USB-linked over Wi-Fi.
- Skip nodes with Bluetooth switched off, at their device limit, or that refused the device
  (`LINK_WEAK` / `CONNECT_FAILED`) in the last 10 s. A `CONNECT_FAILED` 1 (timed out) counts
  only from the second in a row since the device last connected: one says little about the
  node, and the next press should go to the best node again. If `CONNECT_FAILED` comes back, try
  the next best node at once if the device is still advertising.
- Log each decision at info level: device, each node's reading, which nodes didn't hear it and in
  how long, the choice and why; then each node that first hears it after the choice, and how late. The Log
  page and the device's detail show "Connected through Living room (−58 dBm; Bedroom −71)".
- Settings (Nodes → Choosing a node): window length, margin, Classic weak-link
  threshold and refuse time (sent to nodes as §13 keys 4 and 5).

## Crowded nodes (owner, 2027-01-01; not tried on hardware)

A node that carries a lot has little time left to listen, and input through it can stutter. Nodes → Choosing a node →
**When a node is crowded** (`roaming.less_busy`, on by default): if the node that would be chosen is busier than
`roaming.crowded_percent` (20 to 95, default 50), the usual rules choose among the nodes that aren't, as long as one
hears the device better than "Weak means below". The crowded ones follow in order if a connect fails. If every other
node is crowded or hears it weakly, nothing changes.

`busy` of a node in the state is an estimate of how much of its radio time its devices use, from what they send; the
node doesn't measure it. Only Bluetooth LE devices can be steered: a Classic one joins whichever node answers first.
A connected device stays where it is.

## Prefer plugged-in nodes (owner request 2026-12-18)

Under Nodes → Choosing a node, per kind of device (controllers, mice, keyboards, other: `roaming.wired_<kind>`,
off by default): a node plugged into a computer by USB wins over Wi-Fi nodes, even ones that hear
the device better, while it hears the device at `roaming.wired_<kind>_dbm` or better (after its
signal correction; −100 to −30, default −75). The usual rules (margin, the last room) choose among
the plugged-in nodes that qualify; the Wi-Fi nodes follow them, in order, if a connect fails. If no
plugged-in node hears it that well, nothing changes. The device's kind is the one it had when it
last connected; a device not seen yet counts as other. The decision says "plugged into a PC
and heard well enough; preferred over <room> on Wi-Fi". Like all room choosing, this is for
Bluetooth LE devices: a Classic device reconnects to whichever node it reaches first.

## Across a cluster (built 2026-12-17)

The owner expected a controller paired through one server's node to connect through another
server's node, and every node of the cluster to compete for it. Before this each server chose
among its own nodes only: with nodes on two servers, both sent `CONNECT` and the first to
connect won, whatever the signal (seen: a far Wi-Fi node at −99 dBm took the controller from an
adapter node beside it).

- **One server chooses for every node:** of a server and the servers connected to it, the one
  with the lowest id (`Computers::room_chooser`; clients never choose). Every server works it
  out the same way.
- **The others pass their nodes' `ADV_SEEN` on** as cluster "room" messages (`adv`, with the
  node's view: name, correction, USB, Bluetooth off, full), and `CONNECT_FAILED`, `LINK_WEAK`,
  `HANDOFF` and connections (`failed`, `weak`, `handoff`, `connected`), so the chooser's refusals
  and "last node" cover the whole cluster.
- **The chooser decides as before**, over its own nodes and the others' that reported in the last
  10 s, and sends `connect` to the server holding the chosen node, which sends the `CONNECT`.
  A device connected through any server's node isn't chosen for.
- **Another server's node counts for handoffs:** a server whose only node could hand a device
  off lets it, while another server has a node on firmware 0.11 with its Bluetooth on.
- **If a message can't go** (the chooser just went away), the server decides for its own nodes,
  as before clusters. Classic devices still page the shared address: first answer wins.
- Where the device then plays is its "Plays on" setting, whichever server holds the node.

## Weak-link handoff (experimental, owner request 2026-12-16)

Off by default. While a device is connected, other nodes can't hear it, so "another node is
better" can't be measured mid-session. Instead the connected node lets go of a device whose
link stays weak, and the reconnect goes through the normal choice above, where every node
hears it advertise.

- **Node:** the existing once-a-second signal reading (§11). If the average stays below the
  threshold for the duration, the node disconnects the device (reason "handoff"), sends
  `HANDOFF` and doesn't take it back itself for the cooldown, unless the service sends
  `CONNECT` for it (the service may decide this node is still best).
- **Settings (§13 keys):** `0x06` handoff below i8 dBm (0 = off, the default; suggested
  −80), `0x07` for u8 seconds (default 3), `0x08` cooldown u8 seconds (default 30, also
  the minimum time between two handoffs of one device).
- **Message:** `0x45` `HANDOFF` (`protocol/tunnel.md` §14).
- **Service:** on `HANDOFF`, keep the device's virtual USB device attached for a grace
  period (default 5 s; also used for any unexpected drop, and when a node's Wi-Fi link is lost) so Windows and games see a pause,
  not an unplug; if the device reconnects on any node within it, carry on with the same
  virtual device. Pick the node as above; the handing-off node is a candidate like any
  other (a device whose old node is still best goes back). Log each handoff with readings.
- **Classic devices** reconnect by paging, first answer wins, so after a handoff the old
  node refuses the device for the cooldown (like `LINK_WEAK`); LE devices go through the
  service's choice.
- **Window:** Nodes → Choosing a node → "Move devices mid-session (experimental)":
  off/on, threshold, duration, cooldown. The device's detail shows recent handoffs.

### By device type, and each device's own choice (owner request 2026-12-16, firmware 0.11.18)

Moving a keyboard mid-sentence or a mouse mid-drag costs more than it gains, so the owner
can choose which devices move.

- **Types.** Under "Move devices mid-session": Mice, Keyboards, Controllers, Other devices,
  all On by default (so turning moving on behaves as before). They go to the node as §13 key
  `0x0E`, a bitmask (bit 0 mice, 1 keyboards, 2 controllers, 3 other; default `0x0F`).
- **Classifying.** The node judges each device's type from its report descriptor's
  top-level collections when it announces it: Nintendo or Valve Device ID → controller
  (Switch 2 controllers and Steam lizard mode would otherwise read as other or keyboard);
  any Gamepad or Joystick → controller; else Keyboard or Keypad → keyboard; else Mouse or
  Pointer → mouse; else other. A device not yet classified (its descriptor not read) is
  never moved. The node does it in `firmware/src/hid_kind.c` (pure, host-tested), the service
  in `service/core/src/hid_kind.rs` with the same rules, both tested against
  `protocol/hid-kind-vectors.txt`.
- **Each device.** A device's page has "Move mid-session: Default · Always · Never",
  saved in the service's device settings (`handoff`, left out when Default). Default follows
  its type's switch; Always moves it even if its type doesn't; Never keeps it. The main
  switch still rules: off, nothing moves. The service sends the devices with Always or
  Never to each node as `HANDOFF_OVERRIDES` (`0x14`, at most 32, one per bond): once a session,
  after the node lists its settings, and again when a choice changes. The node keeps the list
  in RAM only.
- **Older nodes** (before 0.11.18) don't list key `0x0E`, so the service sends them neither
  it nor the overrides, and they move every device while moving is on. A device's page names
  such nodes while moving is on.
- **A kept device** is logged on the node once ("signal … is weak, but it stays: its kind
  doesn't move" / "its own choice is Never" / "its kind isn't known") until its signal
  recovers.

## Firmware 0.11: how the node does it, and where it differs

Wire formats are exactly as specified. Behaviour choices the spec left open, and the places
where this hardware or BTstack forced something close but different:

- **Mode 1 lasts only while the service is there.** Every SYNC resets to mode 0; the node
  also drops to 0 when no frame has come over USB for 3 s and the Wi-Fi tunnel isn't up.
- **`ADV_SEEN` uses the identity address.** A device advertising with a private address is
  reported under its bond's address (after the node resolves it), so all nodes report the
  same address; `CONNECT` names that address and the node connects to the private address it
  last heard. Reports are also sent while the node is at its device limit or in a handoff
  cooldown (the service skips it or gets `CONNECT_FAILED`), so the Signal page still sees it.
- **One LE connection at a time.** BTstack's LE central makes one connection attempt at a
  time, so up to 4 `CONNECT`s queue on a node; the 5 s limit counts from each `CONNECT`'s
  arrival.
- **Classic check readings:** every 250 ms for 1.5 s (about 6), averaged; the device isn't
  announced until it passes. Only links the device opened (reconnects), not the node's own
  (pairing). **Unverified on the CYW43439:** HCI Read RSSI on a Classic link may report
  relative to the "golden receive power range" (0 when in range) rather than dBm. Then
  readings sit near 0 and the check never drops anything: safe, but it would do nothing.
  Check the Signal page's Classic readings (`LINK_QUALITY` uses the same command).
- **Disconnect reason:** BTstack can only disconnect with 0x13 (remote user terminated), so
  "the reason" is carried by `LINK_WEAK`/`HANDOFF`, sent just before the disconnect. **Risk
  to test:** some Classic controllers may power off rather than page again after a host
  disconnects them with 0x13; then the weak-link drop and Classic handoff would leave the
  controller off instead of moving it.
- **Handoff average:** the mean of the last N once-a-second readings (N = key 0x07, at most
  60), so it needs N readings after each connection before it can act. A device handed off
  isn't handed off again by that node within the cooldown, even if its link stays weak.
- **Refusals** are kept in a table of 12 devices; the oldest goes first if it fills, so at
  worst a device is accepted early, never refused longer.
- **Devices per node:** "most devices at once" is now 1–8 (default 8). BTstack is built for
  9 links (one spare). Classic allows at most 7 active links per node; the controller
  refuses an 8th Classic link, which ends like any failed connection.

## Service 0.11 side (built 2026-12-16): where it differs

`service/src/web/rooms.rs` (rules and state), `service/devices/src/grace.rs` (grace period):

- **Mode 1 at HELLO.** SYNC goes out before `HELLO` in each session, so `ARBITRATION 1` is
  sent when a node on 0.11 or later says `HELLO` (never to older nodes), and again (0 or 1)
  when "When a device wakes near two nodes" changes. Off sends 0: nodes connect first come.
- **Averages** are the mean of each node's readings in the window, rounded down, plus the
  node's signal correction. "Full" uses the node's "most devices at once" setting (else its
  `HELLO` limit) against the devices it holds now. A node that refused a device (`LINK_WEAK`
  for its seconds; `CONNECT_FAILED` for 10 s) is skipped; a node that handed it off is not.
- **After `CONNECT_FAILED`** the next best node from the same decision is tried at once if it
  reported the device in the last 1.5 s; otherwise the next burst decides. A `CONNECT` with no
  answer in 7 s is given up, and sooner when the chosen node reports the device again 1.5 s or more
  after the `CONNECT`: it doesn't listen while it connects, so its link came up and was lost before
  the device was ready, of which a node says nothing (seen 2026-12-25 at −92 to −96 dBm). While a `CONNECT` is out, or the device is connected anywhere,
  readings go only to the Signal page.
- **Settings** are service-wide (`config.toml` `[settings.roaming]`): `window_ms` 50–500,
  `weak_wait_ms` 0–3000 (1500; 0 = off), `weak_wait_dbm` −100..−40 (−75),
  `margin_db` 0–20, `prefer_last`, `weak_dbm` −127..0 (0 = never, default −85), `deny_s`
  1–255, `handoff` with `handoff_dbm` (−80), `handoff_s` (3), `handoff_cooldown_s` (30), and
  `grace_s` 0–30 (5). Keys 0x04–0x08 are sent to each 0.11 node that lists them, when it
  sends its settings and whenever they change, only the keys whose values differ; key 0x06
  is 0 while handoff is off.
- **Grace period** applies to a device handed off (`HANDOFF` in the last 5 s) or dropped with
  a lost-link reason (0x08, 0x22, 0x28, 0x1F, 0x3D, 0x3E). The virtual device gets one
  neutral report (sticks centred, nothing pressed) and stays attached; a device that comes
  back on any node with the same IDs and report descriptor carries on with it (output
  reports follow it to the new node). **Not held:** Joy-Con pairs (either half) and
  passthrough devices are unplugged at once as before. A device switched off (0x13 from the
  device, 0x16 from the node) also goes at once. Note: firmware 0.11 disconnects a weak or
  handed-off Classic link with 0x13 from the node's side; such a device is held only if the
  `HANDOFF` came first (a `LINK_WEAK` drop happens before the device is announced, so there's
  nothing to hold).
- **Window:** Nodes → Choosing a node has every setting; the Signal page links there. A device's detail (Devices and Signal pages) shows its last choice, e.g. "Connected
  through Bedroom (−58 dBm; Living room −71): strongest signal.", and recent handoffs,
  weak-link drops and failed connects. State: `devices[].room {node, node_name, why,
  readings: [{node, node_name, dbm, corrected, skipped}], ago_s}` (null if none) and
  `devices[].room_events [{kind: handoff|link_weak|connect_failed, node, node_name, rssi,
  seconds, status, ago_s}]`.
