# Play with a phone

A guest's phone as a controller on a PC that runs Blueteeth: it scans a code and plays in its
browser. From then on it's a controller like any other. Play → **Phone controller** (on a client:
Network → Remote access). Built 2026-12-31; not yet tried with real games.

## What it can't do

- It lags more than a real controller: the phone's browser, its Wi-Fi and HTTPS come in between.
- It goes through the PC whose code it scanned, so that PC has to stay on. On another PC or a console it
  lags a little more.
- It's listed only while it plays: its name, player number and other settings are gone once it leaves.
- It has no signal, battery or Bluetooth node, so nothing moves it between nodes.
- Home Assistant doesn't get it: every guest would leave a device behind.
- On a client nobody can choose another place for it, as a client changes no settings of devices.
- An iPhone can't vibrate, and can't show the page in full screen.
- The browser warns about the certificate the first time, as it does for the window.
- It needs Network → Remote access turned on. Guests can't open Blueteeth itself with it.

## How it works

| Part | Where |
|---|---|
| Invites, guests, silence | `service/src/web/guests.rs` |
| The phones as a node, keyboards | `service/src/bin/blueteeth-service/guest_pads.rs` |
| What they look like | `service/core/src/phone.rs`, `service/devices/src/phone_pad.rs`, `phone_keys.rs` |
| The phone's page | `service/web/play.html`, `play.css`, `play.js` |
| The panel | `service/web/pages/playphone.js` |

- **A node of its own.** With the first phone the service starts a session with a node inside itself,
  whose serial is this server's id. It announces each phone as an Xbox Wireless Controller, so its
  routing to servers and consoles, player numbers, button profiles, quick switches and automations are
  those of every controller. The window lists no such node.
- **Address.** `0E:50:48`, two bytes of the server's id, and a number: locally administered, so no real
  device has it.
- **Where it plays.** On the server whose code it scanned, whatever the default for devices, until
  somebody moves it: in the window, as any device, or on the phone if its invite allowed that
  (`POST /api/v1/guest/place`).
- **Invite.** `POST /api/v1/guests/invite` (admins; operators if the setting says so) answers with a link per address and
  its QR code. The code, 128 random bits, is in the link's fragment, which browsers don't send, and is
  nowhere else, the window's state included. It works for 10 minutes, for up to 4 phones.
- **Guest.** `POST /api/v1/guest/join` gives the phone a key of 256 random bits. With it a phone can send
  input, choose where it plays if it may, and leave. It isn't a sign-in: every other request needs one. Keys are in memory only, so a
  restart of the service ends them; a guest stays at most 12 hours.
- **Input.** `POST /api/v1/guest/input` holds what is pressed now, sent as soon as it changes, one
  message at a time, and every 250 ms otherwise. The answer has the rumble and the player number.
- **Silence.** After 1 s without a message everything is let go; after 2 minutes the controller is
  unplugged.

## Settings

Network → Servers → **Phones as controllers**, for the cluster or per server:

| Setting | Default | What it does |
|---|---|---|
| `network.phone_controllers` | on | Off: no code can be shown, and phones that play are disconnected at once |
| `network.operators_add_phones` | off | Operators may show a code too, not only admins |

An operator's code never allows more than playing. Only an admin's can let guests choose where they
play, or use a keyboard and mouse. Operators can close a code and send a phone away either way.

## Keyboard and mouse

An admin can also let a guest type and use the mouse, per invite and off by default: **it gives full
control of the PC**. The invite says where: on the server it joined (`keyboard`), or also on every PC
the controller is moved to (`every_pc`), whoever moves it: an admin, an operator, a quick switch, an
automation, or the guest if it may choose. Then they're a second device of the phones' node, at
`0E:50:4B` and the rest of the phone's address, which always follows the controller and isn't listed. A
console takes no keyboard: while the controller plays on one, they're on the server it joined. An operator can't (`403`), and input of this kind from a guest without it is
dropped.

The page has a touchpad (one finger moves, two scroll, a tap clicks, two fingers right-click) and the
keys a phone's keyboard lacks: Esc, Tab, Ctrl, Shift, Super, Alt, AltGr, arrows, Del, Home, End, Page
Up and Down, and under Fn F1–F12, Insert, Print Screen, Caps Lock and Menu. A modifier tapped alone
waits for the next key; held, it works as on a keyboard. **Type** opens the phone's own keyboard.

Virtual keyboards send keys, not letters. Text is turned into the keys a US keyboard has it on, so:

- a PC set to another layout types what it has on those keys;
- letters a US keyboard lacks (é, ß, emoji) can't be typed, and the page says so.
