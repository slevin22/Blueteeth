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

- Collect `ADV_SEEN` for 150 ms from the first report of a burst (configurable 50–500 ms),
  then pick. Use the average of each node's readings in the window, plus that node's
  "signal correction for this spot" (Nodes page).
- Prefer the node the device used last unless another is better by the margin (default
  6 dB, configurable 0–20 dB). Ties go to the last node, then USB-linked over Wi-Fi.
- Skip nodes with Bluetooth switched off, at their device limit, or that refused the device
  (`LINK_WEAK` / `CONNECT_FAILED`) in the last 10 s; if `CONNECT_FAILED` comes back, try
  the next best node at once if the device is still advertising.
- Log each decision at info level: device, each node's reading, the choice and why. The Log
  page and the device's detail show "Connected through Living room (−58 dBm; Bedroom −71)".
- Settings (Settings page, "Choosing a room"): window length, margin, Classic weak-link
  threshold and refuse time (sent to nodes as §13 keys 4 and 5).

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
  period (default 5 s; also used for any unexpected drop) so Windows and games see a pause,
  not an unplug; if the device reconnects on any node within it, carry on with the same
  virtual device. Pick the node as above; the handing-off node is a candidate like any
  other (a device whose old node is still best goes back). Log each handoff with readings.
- **Classic devices** reconnect by paging, first answer wins, so after a handoff the old
  node refuses the device for the cooldown (like `LINK_WEAK`); LE devices go through the
  service's choice.
- **Window:** Settings → "Choosing a room" → "Move devices mid-session (experimental)":
  off/on, threshold, duration, cooldown. The device's detail shows recent handoffs.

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
