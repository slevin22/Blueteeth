# Play with a phone

A guest's phone as a controller on a PC that runs Blueteeth: it scans a code and plays in its
browser. From then on it's a controller like any other. Devices → Pair → **Phone** (on a client:
Network → Access). Built 2026-12-31; not yet tried with real games. Since 2027-01-01 it can be a TV's remote
instead ([below](#as-a-tvs-remote)).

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
- It needs Network → Access turned on. Guests can't open Blueteeth itself with it.

## How it works

| Part | Where |
|---|---|
| Invites, guests, silence | `service/src/web/guests.rs` |
| The phones as a node | `service/src/bin/blueteeth-service/guest_pads.rs` |
| What they look like | `service/core/src/phone.rs`, `service/devices/src/phone_pad.rs` |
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

## As a TV's remote

Built 2027-01-01, not tried on a real TV. The same invite, with `remote: <the TV's id>`; the link's code then starts
with `tv.`, so the page asks no name. On a phone that is signed in to the window, **Open its remote here** on the TV's
page does it without a code to scan.

- **It presses a remote's buttons on that TV, and nothing else.** They are 18 names (`PHONE_REMOTE`,
  `service/devices/src/tv.rs`); any other is ignored. It can't type, move a mouse, or reach a PC. An admin's invite can
  let it change to another TV.
- **It's no controller:** no player number, not among the devices, and it doesn't count as one of the 4. There can be 4
  remotes beside them.
- **Only buttons that do something on that TV are shown**, by its kind and how it's reached (`phone_tvs`,
  `service/src/web/tvs.rs`).
- **The way:** as one-place keys (`service/src/web/sent_keys.rs`), to the server that reaches the TV. All servers need
  this version.
- **It may be silent** for its 12 hours, since a phone is put down during a film; a restart of the service ends it, as
  any guest. What is held is let go after 1 s of silence all the same.

## Settings

Devices → Pair → Phone → **Phones as controllers**, for the cluster or per server:

| Setting | Default | What it does |
|---|---|---|
| `network.phone_controllers` | on | Off: no code can be shown, and phones that play are disconnected at once |
| `network.operators_add_phones` | off | Operators may show a code too, not only admins |

An operator's code never allows more than playing. Only an admin's can let guests choose where they
play. Operators can close a code and send a phone away either way.

## No keyboard or mouse

A phone could also type and use the mouse in 0.9.8-dev.80. Taken out on 2026-12-31 (owner): anyone
signed in as an admin, or holding such a code, could have typed on the PC over the network. Input of
that kind is refused (`400`), and so is an invite that asks for it.
