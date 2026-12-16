# Several Roamba computers — design (2026-12-16)

Goal (gui-plan to-do): a second PC running Roamba can join, and each device is routed to a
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

1. On the **joined** computer's window: Network → "Join another Roamba computer" shows a
   **join code**: 20 base32 characters (100 bits) plus its address, e.g.
   `KQ7M-2XPA-9RTV-HC4D-W8NB @ 192.168.1.50`, valid 10 minutes, one use.
2. On the **main** computer's window: Network → "Add a computer", type the code (and the
   address if discovery is off).
3. Main connects to the joined computer's 47130 with a `PEER_JOIN` exchange sealed by a key
   HMAC-SHA256(join code, "roamba join" ‖ nonces): main sends its 32-byte random link key and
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
