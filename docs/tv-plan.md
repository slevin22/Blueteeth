# TVs and TV boxes: plan

Status: **both ways built 2027-01-01 (node firmware 0.25.0), the owner has it working on a real
TV box since the same day; which of the details below hold isn't written down yet.** The owner chose
Bluetooth first, through a normal node that keeps its controllers, and both in the end. Steps 1 to 4 of §6 are
written; what they say about when each is done is still to be seen on the owner's Google TV Streamer. Step 5, voice, is
not started. Where it is: `firmware/src/tv_node.c`, `protocol/tunnel.md` §26, `service/src/tv_net/`,
`service/src/web/tvs.rs`, and **Devices** (TVs and consoles) in the window. ESP32 nodes can't do it.

Asked for by the owner: control a Chromecast with Google TV or a Google
TV Streamer, without USB, from remotes, controllers, keyboards and mice that connect through any node.

## 1. Goal

A TV box is one more place under **Plays on**, beside the PCs and consoles. Any remote, controller, keyboard or mouse
can be sent there, from any room, with what already moves devices: Home, quick switches, automations and Home Assistant.

**First for boxes with Google TV or Android TV**, which §2 to §6 are about. The others came after: §8.

## 2. Two ways in, and what each can do

| | **A. Home network** | **B. Bluetooth** |
|---|---|---|
| How | The server sends key presses to the box, as Google's phone app does | A node near the box is a Bluetooth keyboard, mouse and gamepad to it |
| Remote's buttons | Yes | Yes |
| Controller as a remote | Yes | Yes |
| Keyboard | Keys one by one; held keys and shortcuts to be tried | Yes, as a real one |
| Mouse | **No:** the protocol has no pointer | Yes |
| Controller in games | **No:** it has gamepad buttons, but no sticks | Yes, one player for each node (§5) |
| Node near the box | Not needed | Needed, with firmware of its own |
| Set up | Type the code the TV shows, once | Pair it in the box's Bluetooth settings, once |
| Waking the box | Only if it stays on the network asleep: to be tried | Likely, as its own remote does: to be tried |
| Work | Service and window only | Firmware, tunnel, service, window |

**First recommended: A, then B as an addition; the owner chose B first.** A gives remotes, controllers as remotes and simple typing, with no
change to a node. B adds the mouse, real keyboards and games. The window shows one box; once both are set up, each
input goes the way that can carry it, and keys go by Bluetooth if the network doesn't answer.

## 3. How it works

```text
remote, controller, keyboard → any node → server ─ A: home network ────────────→ TV box
                             (Bluetooth)         └ B: tunnel → node near it ─ Bluetooth ↗
```

### A. Home network

The Android TV Remote protocol, version 2: TLS to the box with a certificate each way, and small messages in it. It
comes with the box, and needs no developer mode. What is known is from
[androidtvremote2](https://github.com/tronikos/androidtvremote2), which Home Assistant uses; Google documents only the
pairing. Read 2027-01-01, not tried here:

- Found by mDNS as `_androidtvremote2._tcp`. Typing the address works too. A paired box that isn't at its address is
  looked for the same way, and known by its certificate: its new address is saved. mDNS doesn't cross routers.
- Pairing: the TV shows a code, and both sides prove they know it with a hash of it and the two RSA keys.
- A key press is a key code with *press*, *hold* or *let go*. The codes are Android's: arrows, select, back, home,
  media, volume, letters, gamepad buttons, wake, sleep.
- The box tells if it's on, its volume and the app in front.
- It also takes voice, as 16-bit sound at 8 kHz, and links that open an app.

The server that has the box's certificate holds the connection. A device on another server's node goes there the way
it goes to another PC. `rustls` and `rcgen` are in the service already; the messages are few enough to write by hand.
**No new crate is expected.** Whether ours makes the RSA key the box wants is checked first.

### B. Bluetooth

The node advertises as one Bluetooth LE device with a keyboard, media keys, a mouse and a gamepad (HID over GATT).
BTstack has the service for it (`hids_device`) and examples.

- **An address of its own.** All nodes share one Bluetooth address for controllers (`protocol/tunnel.md` §15). To the
  box the node uses another, random one, so the two don't mix. The Switch 2 wake-up already sends from another address
  (`switch2_wake.c`), but doesn't connect with it.
- **Both roles at once.** The node is the box's keyboard while controllers are connected to it. The radio should be
  able to; nobody was found who does it on a Pico. **This is B's main risk.**
- Pico 2 boards first. The others later, if at all.

## 4. What buttons do

**Remotes:** each button is what it says. The voice button needs the remote's own protocol and comes last (§6). Google's
remote runs volume and power over infrared if it's set up so; those reach no node. A remote belongs to one host at a
time: paired with Blueteeth, it no longer talks to the box directly.

**Controllers as a remote:**

| Controller | Box |
|---|---|
| D-pad, left stick | Arrows; held, they repeat |
| Bottom button (A, ✕) | Select; held, a long press |
| Right button (B, ○) | Back |
| Home button | Home |
| Start | Play or pause |
| Left and right shoulder | Back and forward in the video |
| Left and right trigger | Volume down and up |
| Top button (Y, △) | Mute |
| Left button (X, □) | Search |
| View, Share | Menu |

Nintendo controllers go by label or position, as set. With B, a switch on the box's page chooses **Remote** or **Game
controller**, and a quick switch can change it.

**Keyboards:** arrows, Enter and media keys as they are, Esc is Back, the Windows key is Home.

## 5. Limits

- **Not for games before B.** With A a controller is a remote only.
- **One game controller for each node with B**, most likely: Android seems to take one Bluetooth device as one
  controller, whatever it says it has.
- **Some apps ignore keys** sent over the network. Netflix is reported to; to be tried.
- **The box must keep its remote service.** Google can change the protocol, as it did from version 1 to 2.
- **A box that sleeps deeply leaves the network** and can't be woken by A.
- Protected sign-in screens may refuse typed text.

## 6. Steps

| Step | What | Done when |
|---|---|---|
| **1. Talk to the box** | Pairing with the TV's code, keys, and its state. A small remote in the window | The window's remote moves around the owner's Google TV, and it's known if it wakes and if Netflix listens |
| **2. A place to play** | The box under **Plays on**; remotes, controllers as remotes, keyboards; quick switches, automations, Home Assistant; other servers | A controller and a remote, each through another room's node, run the TV for an evening |
| **3. Bluetooth trial** | Firmware: a node pairs with the box as a keyboard and mouse, while a controller is connected to it | The mouse moves, the controller's delay is known, and it's known if a key wakes the box |
| **4. Mouse, keyboard, games** | B joined to step 2, and the choice of Remote or Game controller | A game and a browser with a mouse work on the box |
| **5. Voice** | The voice button of remotes that have one | Later, if wanted |

Steps 1 and 2 touch no firmware. Step 3 decides if step 4 is built.

**Safety.** Who may move a device may use the TV. Only admins add or remove a box. Its certificate's key is kept with the
service's other secrets. The box's own certificate is remembered when it's paired, and another one is refused.

## 7. Questions for the owner

Answered 2027-01-01: a Google TV Streamer, and the remote of a Chromecast with Google TV; both ways, Bluetooth first. Open:
the third.

1. Which box, and which remotes: the one that came with it, or others?
2. Is a mouse, or playing games on the box, wanted enough for a node beside the TV? If not, the plan ends at step 2.
3. Is there a node within a few metres of the TV now? For B it needs a Pico 2 board.

## 8. Other TVs

Built 2027-01-01, at the owner's wish. **None of it has been tried on a real one:** nobody here has any. It's written from
what others found out, and from Roku's own documentation, and tested only against stand-ins. The window says so where one
is added.

| | Bluetooth, through a node | Home network | Asks for |
|---|---|---|---|
| **Apple TV** | As a keyboard: no mouse, controllers are remotes | Moving, choosing, playing, volume | A 4-digit code; a wrong one ends the attempt |
| **Samsung** (Tizen, 2016 on) | No | Keys | *Allow* on the TV's screen |
| **LG** (webOS) | No | Keys | *Allow* on the TV's screen |
| **Hisense** (VIDAA) | No | Keys, older ones only | A 4-digit code |
| **Roku** | No: it takes no Bluetooth keyboard | Keys | Nothing, but a setting: Control by mobile apps, Enabled |
| **Fire TV** | As Google TV | No | Pairing in its settings |

**What they can't do**

- Over the network there's no mouse, no typing and no game controller on any of them.
- None can be turned on from standby for sure; a TV that leaves the network can't be reached.
- **Hisense:** many VIDAA TVs from 2022 on let in only an app with Hisense's own certificate. Blueteeth has none, so those
  don't work. A Hisense with Google TV, Roku or Fire TV is added as that.
- **Roku:** its documentation says products of others may not send these commands. It works without asking Roku, and
  Roku may stop it.
- **Fire TV:** the newest ones run Vega OS. Whether those take a node isn't known.
- **LG** is asked as its own open kit for apps asks.
- Except Google's and Apple's, these TVs have no way to prove which they are. They're known by the id they say, so
  something else on the home network could pose as one and would see the keys.

What a TV gave for next time (Samsung's token, LG's key) and the Apple TV's pairing are kept with the service's secrets,
not in the settings the servers share. Where it is: `service/src/tv_net/apple` (the Companion protocol), `brands`
(one file each), `service/config/src/tvs.rs` (`kind`).
