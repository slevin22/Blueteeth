# Quick switching

Press buttons you choose on a controller, keyboard or mouse, and it moves to your next PC, alone or
with a group: a keyboard and mouse together, say. Press again to go on to the PC after that. It needs
two or more PCs in a [cluster](clustering.md).

## Set one up

1. In the window of any server, open **Devices → Quick switching → Add a quick switch**.
2. **Pressed on**: the device with the buttons.
3. **Set the buttons**: press up to 4 together on it, then let go.
4. **Hold**: at once, or only after they're held for a moment.
5. **Move these**: the devices that go. The one with the buttons needn't be among them.
6. **To the next of**: every PC, by name, or the ones you tick, in that order.

**Switch now** does what the buttons do, to try it.

## Good to know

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

Anyone who may change devices in the window can do this, including a phone signed in as an Operator.

## How it works

- **Settings** (`config.toml` `[quick_switches.<id>]`, shared in the cluster one field at a time):
  `name`, `devices`, `device`, `buttons`, `hold_ms` (0–5000), `computers` (ids; empty: all). At most 16,
  each with up to 8 devices, 4 buttons and 16 PCs. A button is `pad:LB`, `key:E0` (a keyboard usage, hex),
  `media:00E9` (a consumer usage, hex) or `button:4`. One left incomplete by changes on two servers at
  once does nothing, and the window says so.
- **Where it's watched:** on the PC the device plays on, in its node's thread
  (`service/src/quick_switch.rs`), from the converted controls, or for a keyboard or mouse from its own
  reports by its descriptor. A hold fires on time even though a held key sends nothing.
- **Moving** (`service/src/web/quick.rs`): one settings edit for all the devices. The server holding each
  device's node then moves it.
- **A client's request** is a cluster message, `{"t": "quick", "id"}`. A server takes it only from a member,
  for a quick switch there is, and only if its device plays on the PC that asks.
- **Letting go:** before a device is unplugged, its virtual device sends its neutral report. A keyboard
  or mouse passed through as it is gets all zeros, for each report with only keys, buttons and movement.
- **API:** `POST /api/v1/quick-switches`, `PATCH` and `DELETE /api/v1/quick-switches/<id>`, `POST …/<id>/run`,
  and `POST /api/v1/devices/<address>/buttons` to listen. The state lists them as `quick_switches`.
