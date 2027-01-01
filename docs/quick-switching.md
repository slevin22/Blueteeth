# Quick switching

Press buttons you choose on a controller, keyboard or mouse, and it moves to your next PC, alone or
with a group: a keyboard and mouse together, say. Press again to go on to the PC after that. It needs
two or more PCs in a [cluster](clustering.md).

Buttons can also [press a key that always goes to one place](#keys-that-always-go-to-one-place): mute one PC,
pause the TV box, or turn one PC's volume, wherever the device plays.

## Set one up

1. In the window of any server, open **Play → Quick switches → Add a quick switch**.
2. **Pressed on**: the device with the buttons, or **Any of a kind**: every controller, keyboard or mouse, a
   console's controllers, one model, or one maker's devices. Untick the ones to leave out.
3. **Set the buttons**: press up to 4 together on it, then let go.
4. **Hold**: at once, or only after they're held for a moment.
5. **Move these**: the devices that go. The one with the buttons needn't be among them. With **All of a
   kind**, every device of a type, console, model or maker goes, less those you untick. With **Any of a kind**
   above, the usual choice is **The one pressed on**: the same buttons work on each device, and each moves
   only itself.
6. **To the next of**: every PC, by name; the **PCs in a room**, by name: the room the device is in (its
   node's), or one you choose; or the ones you tick, in that order.

**Switch now** does what the buttons do, to try it.

## Keys that always go to one place

1. **Play → Quick switches → Add a quick switch**, then **Press a key in one place**.
2. **Pressed on**, **Buttons** and **Hold** are as above. With **Any of a kind**, the same buttons work on every
   controller, say.
3. **Always on**: the PC or TV box it goes to.
4. **What is pressed there**: mute, volume, play or pause and the like, a keyboard key or shortcut, or **The same
   key** when the button is a single key.

**Press now** does what the buttons do.

**A keyboard's volume knob:** set **Buttons** by turning it up, choose **The same key**, and tick **Volume down too,
for a volume knob**. That works for a knob that sends volume up and down as keys, as most do. One that
only the keyboard itself knows of can't be used.

Know before you rely on it:

- **A combination still reaches the place the device plays on.** Only a single key at once, without a hold, is
  kept from it, unless you tick **Also where the device plays**. Pick a combination that does nothing in your games.
- **A place that is off gets nothing,** and nothing is kept for later.
- **Not to consoles:** they have no such keys.
- **Volume and mute are the PC's or the TV box's own,** as with the keys on a keyboard. What a TV box makes of a key is up
  to it.
- **Held as long as you hold the buttons,** so volume goes on changing. With a hold time it's pressed once.
- **Only an admin sets these up,** as keys on another PC could type commands there. Operators can press them.
- Every server and client that should take part needs 0.9.8 or later.

## The pop-up

A quick switch shows a small list of the PCs it goes through, with the one the devices went to lit, for two
seconds. Press again while it shows and the next one lights up. Under **Play → Quick switches → Pop-up**
choose where it shows: every PC that plays devices (the default), the PC they leave and the one they go to,
only one of those, only PCs you choose, or none. Also choose the corner.

It's drawn by the tray icon, so only on PCs where that runs. It takes no focus, clicks go through it, and it
never appears in the taskbar, so it doesn't pull a game out of full screen. A game in **exclusive** full
screen draws over it: you don't see it, and the game isn't disturbed. On Linux with Wayland and no X11, it's
an ordinary notification.

## Good to know

- **Devices of a kind** include ones you pair later. A device that hasn't connected since the service
  started is known only by its name, which is enough for a model or the consoles' own controllers.
- **Servers that play no devices** ([Network → Servers](clustering.md#a-server-that-plays-no-devices-owner-2026-12-24))
  are never a stop, also when they're in a list.
- **The buttons still reach the PC.** Pick ones that do nothing there (F13 to F24, Pause, a mouse's side
  buttons), a combination, or a hold. The window warns about a single ordinary button without a hold.
- **PCs that are off are skipped.** If no other is on, nothing moves.
- **It lasts.** It sets each device's **Plays on**, as the Devices page and **Steal device** do, until
  something changes it.
- **One move per press.** Buttons still held when a device arrives don't send it on: let go first. That
  also goes for the first press after a device connects.
- **Nothing stays held.** The PC a device leaves is told that everything was let go.
- **What counts as a button:** a controller's buttons, D-pad and triggers (half pulled); a keyboard's keys
  and media keys; a mouse's buttons. Not sticks, movement or the wheel. A controller presented as an
  Xbox controller goes by the Xbox names, after **Face buttons** is applied. Some keyboards handle the
  Fn key themselves and never send it.
- **Joy-Con pairs** move whole. Choose the pair as it shows in the list.
- **Clients** ([docs/clustering.md](clustering.md#clients)) change no settings, so one asks a server it's
  linked to. With no server on, nothing moves.
- Every server and client that should take part needs a Blueteeth version with quick switching: a
  device can't be moved on by its buttons from a PC with an older one.

## Privacy

Setting the buttons listens to that one device, on the PC it plays on, for one combination: it ends when
you let go, or after 20 seconds, and the log says that it began. Which keys were pressed is never
logged, and nothing but the combination you save is kept. Otherwise only devices with a quick switch are
watched, for its buttons only.

Anyone who may change devices in the window can do this, including a phone signed in as an
Operator. Only setting the buttons takes an admin there, since it listens to what is pressed.

## How it works

- **Settings** (`config.toml` `[quick_switches.<id>]`, shared in the cluster one field at a time):
  `name`, `devices`, `device`, `buttons`, `hold_ms` (0–5000), `computers` (ids; empty: all), or `room` in
  place of `computers` (a room's id, or `here`; servers before 0.9.0 take it for all). At most 16,
  each with up to 8 devices, 4 buttons and 16 PCs. In place of `device`, `device_match` says a kind, and
  `device_except` which devices not; `devices_match` and `devices_except` do the same for `devices`. With
  neither `devices` nor `devices_match`, the device pressed on moves. A kind (`service/core/src/traits.rs`) is
  `type:controller`, `console:playstation`, `model:<name>` or `maker:sony` (a vendor ID in hex for a maker
  without a name). Servers before 0.7.0 ignore these fields and don't act on such a quick switch. A button is `pad:LB`, `key:E0` (a keyboard usage, hex),
  `media:00E9` (a consumer usage, hex) or `button:4`. One left incomplete by changes on two servers at
  once does nothing, and the window says so.
- **Where it's watched:** on the PC the device plays on, in its node's thread
  (`service/devices/src/quick_switch.rs`), from the converted controls, or for a keyboard or mouse from its own
  reports by its descriptor. A hold fires on time even though a held key sends nothing.
- **Moving** (`service/src/web/quick.rs`): one settings edit for all the devices. The server holding each
  device's node then moves it.
- **A client's request** is a cluster message, `{"t": "quick", "id", "device"}` (the device pressed on). A server takes it only from a member,
  for a quick switch there is, and only if its device plays on the PC that asks.
- **Letting go:** before a device is unplugged, its virtual device sends its neutral report. A keyboard
  or mouse passed through as it is gets all zeros, for each report with only keys, buttons and movement.
- **The pop-up** (`service/src/web/popup.rs`, `tray/src/popup.rs`): the server that moved the devices tells the
  others at once, and each tray waits on `GET /api/v1/popup?after=<n>`, which answers as soon as there is
  one. Settings: `quick_popup` (`show_on`, `computers`, `corner`).
- **Keys that go to one place** (`[sent_keys.<id>]`, `service/config/src/sent_keys.rs`, at most 32): `name`, `device`,
  `device_match`, `device_except`, `buttons`, `hold_ms`, `place` (a computer's id, or `tv:<id>`), `keys` (empty: the same
  key) and `also`. The server that reads the device sends `{"t": "keys", "to", "id", "device", "say"}` to the one
  that is the place, or reaches the TV box; two that aren't linked go through a server, once. Only the id is sent: what
  is pressed is looked up at the other end. While they're held that is said again every 0.3 s, and after 1.2 s without it
  they're let go, so nothing sticks. On a PC they're pressed on a small virtual keyboard
  (`service/devices/src/extra_keys.rs`), plugged in as long as any go there. API: `POST /api/v1/sent-keys`, `PATCH` and
  `DELETE /api/v1/sent-keys/<id>`, `POST …/<id>/run`.
- **API:** `POST /api/v1/quick-switches`, `PATCH` and `DELETE /api/v1/quick-switches/<id>`, `POST …/<id>/run`,
  and `POST /api/v1/devices/<address>/buttons` to listen. The state lists them as `quick_switches`.
