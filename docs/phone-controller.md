# Play with a phone

A guest's phone as a controller on a PC that runs Blueteeth: it scans a code and plays in its
browser. Play → **Phone controller** (on a client: Network → Remote access). Built 2026-12-31; not yet tried with real games.

## What it can't do

- It lags more than a real controller: the phone's browser, its Wi-Fi and HTTPS come in between.
- It plays on the PC whose window shows the code, not on a console or another server.
- Games see an Xbox 360 controller, but it takes none of Blueteeth's player slots.
- An iPhone can't vibrate, and can't show the page in full screen.
- The browser warns about the certificate the first time, as it does for the window.
- It needs Network → Remote access turned on. Guests can't open Blueteeth itself with it.

## How it works

| Part | Where |
|---|---|
| Invites, guests, silence | `service/src/web/guests.rs` |
| The virtual devices | `service/src/bin/blueteeth-service/guest_pads.rs`, `service/devices/src/phone_keys.rs` |
| The phone's page | `service/web/play.html`, `play.css`, `play.js` |
| The panel | `service/web/pages/playphone.js` |

- **Invite.** `POST /api/v1/guests/invite` (operators and admins) answers with a link per address and
  its QR code. The code, 128 random bits, is in the link's fragment, which browsers don't send, and is
  nowhere else, the window's state included. It works for 10 minutes, for up to 4 phones.
- **Guest.** `POST /api/v1/guest/join` gives the phone a key of 256 random bits. With it a phone can send
  input and leave. It isn't a sign-in: every other request needs one. Keys are in memory only, so a
  restart of the service ends them; a guest stays at most 12 hours.
- **Input.** `POST /api/v1/guest/input` holds what is pressed now, sent as soon as it changes, one
  message at a time, and every 250 ms otherwise. The answer has the rumble and the PC's player number.
- **Silence.** After 1 s without a message everything is let go; after 2 minutes the controller is
  unplugged.

## Keyboard and mouse

An admin can also let a guest type and use the mouse, per invite and off by default: **it gives full
control of the PC**. An operator can't (`403`), and input of this kind from a guest without it is
dropped.

The page has a touchpad (one finger moves, two scroll, a tap clicks, two fingers right-click) and the
keys a phone's keyboard lacks: Esc, Tab, Ctrl, Shift, Super, Alt, AltGr, arrows, Del, Home, End, Page
Up and Down, and under Fn F1–F12, Insert, Print Screen, Caps Lock and Menu. A modifier tapped alone
waits for the next key; held, it works as on a keyboard. **Type** opens the phone's own keyboard.

Virtual keyboards send keys, not letters. Text is turned into the keys a US keyboard has it on, so:

- a PC set to another layout types what it has on those keys;
- letters a US keyboard lacks (é, ß, emoji) can't be typed, and the page says so.
