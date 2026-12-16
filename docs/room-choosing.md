# Choosing a room (signal-based arbitration)

Owner request, 2026-12-16: every node's gauge on the Signal page should show the signal it
hears, and a device should connect to the node that hears it best. Design: `docs/plan.md`
§3.4. This file is the message spec for both sides; it moves into `protocol/tunnel.md` as
§14 once the pairing work (§12–§13) has landed. Firmware 0.11.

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

## Messages (coordination range 0x40–0x4F)

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x40` | `ARBITRATION` | service → node | mode u8: 0 node decides (first come), 1 service decides (LE). Sent after SYNC; a node falls back to 0 whenever its link to the service drops. |
| `0x41` | `ADV_SEEN` | node → service | addr_type u8, addr[6], rssi i8, kind u8 (0 undirected, 1 directed to us, 2 Switch 2 wake-up), flags u8 (bit 0: bonded on this node) |
| `0x42` | `CONNECT` | service → node | addr_type u8, addr[6] |
| `0x43` | `CONNECT_FAILED` | node → service | addr_type u8, addr[6], status u8: 1 timed out (stopped advertising), 2 table full / over the device limit, 3 Bluetooth off, 4 not bonded here, 5 busy pairing |
| `0x44` | `LINK_WEAK` | node → service | transport u8, addr[6], rssi i8 (average), seconds u8 (refused for) |

- **ADV_SEEN rate:** for bonded devices only, first heard, then at most every 100 ms per
  device while it keeps advertising. Mode 1 only (mode 0 nodes just connect).
- **CONNECT:** the node connects at once (it keeps the latest advertisement's details). If
  the device was already connected elsewhere meanwhile the service doesn't send it. A node
  that already has the device ignores it. After 5 s without a connection: `CONNECT_FAILED`
  status 1.
- **Classic weak-link check:** node settings (§13) gain key `0x04` "weak link below" i8 dBm
  (default −85, 0 = never drop) and `0x05` "refuse for" u8 seconds (default 10). The check
  runs only on new connections, never later in a session (no roaming mid-game).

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
