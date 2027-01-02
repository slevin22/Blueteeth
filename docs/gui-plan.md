# Blueteeth settings window: configuration plan

Version 0.1 — 2026-12-15, built since. Kept as the design record, with what changed noted in place: the
menu and several pages have moved on, and the window's own Guide describes what's there now. §9 is the
list of requests. Look and behavior follow
`3 Resources/Claude Standards/GUI standards.md` v1.6 (the Antsible look). The mockup is
`docs/gui-mockup/project/*.dc.html` (published as the canvas "Blueteeth window mockup"; mockup data).

---

## 1. What it is

| Surface | What it does |
|---|---|
| **Tray icon, left or right click** | The quick menu (`tray/`: status line, devices, nodes, Open Blueteeth, Add device…, start with Windows, quit). Today a left click opens the page; it changes to show the menu, as Windows does for most tray apps. |
| **Tray icon, double click** | Opens the **Blueteeth window**. If it's open, brings it to the front on the page it's on; if it was in front already, it goes to its home page (owner, 2026-12-31), but not while something is being typed. "Add device…" always goes to that page. "Open Blueteeth" in the menu does the same. Windows only: on Linux another window opens. The tray finds it by its title, `Blueteeth: …`, so a window that lost the service is left alone, and so is a browser window that shows another tab. |
| **Blueteeth window** | A local web page served by the service on `127.0.0.1:47800` (the tray's existing default), opened in an app-style browser window (Edge or Chrome `--app=`, so there is no address bar or tabs). If neither exists, the default browser. |
| **Node console (COM port)** | Stays, for development and recovery. Everything in it that a person needs gets a place in the window. |

Why a web page (plan §4.2 already chose it):
- One UI for Windows and Linux; the service is the single owner of state, so there's nothing to
  keep in sync between two programs.
- Live data (signal, report rates) streams easily (server-sent events).
- The same page can be opened from a phone on the LAN: built 2026-12-16 over HTTPS with a
  sign-in code (docs/lan-window.md). **Off by default.**

Security, since a local web page is reachable by every local program and by web pages through
DNS rebinding:
- Listens on `127.0.0.1` only. Checks the `Host` and `Origin` headers on every request.
- **Full control is for the PC's administrators** (owner, 2026-12-25); everybody else on it gets a
  limited window. How the service tells them apart: [packaging.md](packaging.md), "Who controls the
  window". The two tokens below say that a page came from this window, not who is asking.
- The tray opens the window with the token after the `#` (`/#t=<token>`, never sent to the
  server); the page moves it to `sessionStorage`, takes it out of the address, and sends it in
  `X-Blueteeth-Token` on every call (no cookie: cookies ignore ports, so every server on
  `127.0.0.1` would be sent it). Without it the page shows "Open Blueteeth from the tray icon".
  Its Refresh (owner, 2026-12-17) opens the page as the tray would: the service gives the token
  to a `POST /api/v1/reopen` from the window's own `Origin` (which a browser always sends on a
  `POST`; `Host` checked as always; never over the network), and the page reloads with it. No
  tray step (owner, 2026-12-17): the token file is readable by every user of the PC, so the tray
  added no protection. A web page elsewhere can't ask. This token alone gives nobody full control.
- **The token optional (owner, 2026-12-17, built 2026-12-17).** Settings → Advanced → "Only open
  from the tray icon" (`advanced.tray_only`, per server, on by default). Off: `http://127.0.0.1:<port>` opens in any browser. A request without a token is a
  limited one, whoever sends it; the page fetches the token itself (`POST /api/v1/reopen`, once, and
  again after the service restarted), so an administrator's window has full control all the same.
  Kept either way: the
  `Host` and `Origin` checks, and `Sec-Fetch-Site` (which browsers send on every request): only
  `same-origin` and `none` pass, so another site's request is refused even when it couldn't read
  the answer (an image or a link firing a GET).
- **Developer mode** (`advanced.developer`, owner, 2026-12-31; off by default, each server for itself only) shows the
  settings for working on Blueteeth itself: window files from a folder, and an address the sidebar links to as Progress
  (`advanced.progress_url`, empty by default: no link), opened by the tray icon in the default browser. Turning it off turns the folder off too.
- **Window files from a folder** (`advanced.window_files`, off by default, each server for itself only): the window on
  this PC gets its files from a folder, read at each load, to try a change without a build. Turning it on makes
  `%ProgramData%\Blueteeth Window` with the built-in files, for administrators and whoever turned it on to change.
  An upgrade brings every file there to the new version as the service starts (owner, 2026-12-31): one that was changed
  and that the new version replaces is moved to `Changed before <version>` in the folder. "Upgrade…" says so before,
  and a note in the window after. Another folder, such as
  `service/web`, can be typed in; nothing is written to it. "Open folder in Explorer" goes through the tray icon. A
  folder that anyone but an administrator can change is refused. `/?built-in` uses the built-in files for 10 minutes. A new file
  has to be in `assets.rs` first (`service/src/web/window_files.rs`).
- **To do (owner, 2026-12-17): a sign-in page with LDAP, OIDC and SAML.** Sign-in to the window
  (owner, 2026-12-17) for other devices: other PCs, phones and tablets on the network. On this
  PC it is optional and off by default (then the token, or nothing when the token is off). Through
  a directory (LDAP), an OpenID Connect provider, or a SAML identity provider. To work out first:
  which crates (each needs the owner's approval), where the settings and secrets live (shared
  across the cluster), and how it sits beside today's sign-in code for phones and tablets.
- Strict CSP (`default-src 'self'`), no CDN, fonts served locally. Device names are shown
  through `textContent` only.
- Bluetooth keys are never sent to the page. Bond export is a file written by the service,
  encrypted with a passphrase (§9, "Pairings file, diagnostics and reset").

## 2. How settings are stored and applied

- **One owner:** the service. It keeps `config.toml` (human-readable, commented) under
  `%ProgramData%\Blueteeth\` (Linux: `/etc/blueteeth/`), and secrets (bond keys, Wi-Fi passwords,
  node pre-shared keys) in a separate store: DPAPI on Windows, a root-only file on Linux.
- **Scopes:** each setting is **global**, **per node** or **per device**. A per-device setting
  can override a global default (for example the stick dead zone); the page shows "default" or
  "changed here" with a way back.
- **Saved at once.** Every control saves when changed (no Save button), and says when it takes
  effect: **now**, **next connect** (the device reconnects; offered as a button), or **node
  restart**. Changes are logged with old and new value, and the last 20 can be undone from the
  Log page.
- **Devices are keyed by Bluetooth address** (identity address for LE), so settings follow a
  device across nodes and rooms.
- The page talks to the service through a small JSON API (`/api/...`) plus one event stream
  (`/api/events`) for live data. The tray quick menu uses the same API.

## 3. Window layout and sections

Desktop, following the standards: a 72 px **slim bar** on the left, panels floating with 12 px
gaps, three to five large curved corners per screen. Phone width (later, for LAN access) turns
the slim bar into a bottom row.

| Slim bar | Its tabs | What it's for |
|---|---|---|
| **Home** | Rooms (opens first), Map | What's going on now |
| **Devices** | All devices, Pair | What you play with, and on |
| **Play** | Players, Controls, Automations | How you play |
| **Nodes** | Nodes, Coverage, Wi-Fi | What connects it all |
| **Network** | Servers (opens first), Access | What connects it all |
| **Diagnose** | What happened, Test, Signal, Radio, Capture, Log | What went wrong, and why |
| **Settings** | General, Notifications, Updates, Home Assistant, Advanced | How Blueteeth itself behaves |
| **Guide** | | How to do it |

On a phone: Home, Devices, Play, Nodes and More.

**How values are shown** (owner, 2026-12-31):
- **A word with the number:** "Good, −58 dBm", and one mark for weak in every signal bar (`signalText`, `signalBar`).
- **One fact once:** not in a table and a drawing of the same page, nor in two pages' settings.
- **What it does now on top** (`.readouts`), then its settings in groups by subject; serials and addresses folded.
- **A pop-up** (`popup.js`) only for a short choice that is made and left: where a device plays, an icon, adding or
  joining a server. Forms that are written at length and "are you sure?" stay in the page.
- **A hint is one sentence;** the rest of a long one is under More (`fold`). A cost or a risk is in the first sentence.
- **Lined up:** every panel has the same side padding, headings of panels side by side are level, a fold's arrow comes
  after its heading, and a setting's label and control keep to their two columns.
- **As tall as what it says:** no panel is stretched to the window's end.

### 3.1 Glossary: the words the window uses (approved 2026-12-16)

One word per thing, in every page, hint, error and log line the window shows. Settings keys and
stored values don't change with them (`joycon: pair|single`, `players.pinned_away`).

| Word | Means | Not |
|---|---|---|
| **node** | The board that listens in a room. Only where the hardware matters: Nodes, Firmware, Network. | "Pico", "adapter" |
| **room** | Where a device is: the node's name. "Connected in Living room". | "node" for a place |
| **device** | Anything paired. | — |
| **controller** | A gamepad. | "pad", "gamepad" |
| **pair** | Bluetooth pairing only: Pair page, "Pair a device", "Paired". | "pair" for Joy-Con |
| **together** / **on its own** | Joy-Con halves used as one controller, or each alone. "Joy-Con: Together / On its own"; "Together with: <name>"; global "Joy-Con halves: Together / On their own"; Home "L 60% · R 55%". | "pair mode", "single mode", "Pair with" |
| **asleep** | A paired device that isn't connected. Players: "held for DualSense (asleep)". | "away", "not connected" |
| **offline: <reason>** | A node (or PC) that can't be reached: "Offline: not plugged in", "Offline: can't reach it over Wi-Fi" (from the node's last link, which a node known only from the cluster has too). | "unreachable", "not reachable", a bare "Not plugged in" |
| **Bluetooth LE** / **Classic Bluetooth** | The two kinds of Bluetooth. | "LE", "Low Energy", "BLE", "classic" |
| **Remote access** | Opening the window from another PC, a phone or a tablet on the network (owner, 2026-12-25: it isn't only phones): Network → Access, setting "Open this window from other PCs, phones and tablets", list "Signed-in devices". | "Phones", "Phone access" |
| **PC** | Another PC running Blueteeth: "Plays on", "a removed PC". **This PC** is this one's name. | "computer", "machine" for another one |
| **shared Bluetooth address** | The address every node uses, so "Your controllers see all nodes as one Bluetooth adapter." A node without it shows **Own address**, and Home a notice with a link to it. | "identity" |
| **On / Off** | Every two-way setting. | "Yes / No" |

Room-choosing settings have one set of labels (`service/web/rooms.js`), on the
Settings page: "When a device wakes near two rooms", **Listen for**, "Better by at least", "Prefer the
room it used last", "Drop a weak new Classic Bluetooth link", "Weak means below", "Then refuse it
for", "Move devices mid-session" (and under it "Mice", "Keyboards", "Controllers", "Other
devices"), "Keep a dropped controller for". Each control's aria-label is its
visible label. Home's logo is the page's look; a visually hidden h1 "Home" names the page.

### 3.2 Where things go (owner, 2027-01-01)

**Each thing has one home, and the other places link to it.** The table above is the test for a new page or
setting: a button profile is how you play, so it's made under Play; a controller is what you play with, so the
profile it uses is chosen on its page, with a link to the profile.

- **Devices** also holds the TVs and consoles devices play on (`ends.js`): a TV box, and a console with every node
  that is a controller of it. **Pair** has the four kinds: a controller, keyboard, mouse or sound; a console; a TV
  box; a phone.
- **Controls** has button profiles, quick switches and keys that always go to one place. They stay three things:
  they look alike to set, and are used differently. "Macro" is only what a button profile presses.
- **Nodes** is in the bar by itself because it's opened often; firmware and "Choosing a node" are reached from it.
- **Rooms are changed on Home only.** Wherever something is put in a room, the list ends with "New room…"
  (`places.js roomPicker`).
- **Links go both ways** (`links.js linkTo`): if A's page links to B, B's links to A. Following one shows
  "← Back to …" until another page is opened. Help, menus, tabs, and a list with its own items don't.
- **A link takes no line of its own** (owner, 2027-01-01). What is chosen in a control opens from a button beside it, with
  a gap so that it isn't taken for a part of the control (`joined`, `opens`); a readout opens where it's from (`tile`); a name in a sentence is the link; the map is an icon
  beside the name (`onMap`). Rows of buttons are for what you do, not where you can go. Links to a page in general,
  which the menu has too, are left out.
- **Every list** is drawn by `listing.js`: search and filters from 8 rows, Group by and Columns always, kept in the
  browser per list. On a phone those are under View, and a row's cells go below each other. The log and the
  timeline keep their order.
- **Old addresses** still open the right page (`MOVED` in `app.js`).

### 3.3 The map (Home → Map)

`graph.js` draws and moves it, `paths.js` works out what is connected to what, `plan.js` is the floor plan,
`pages/map.js` the page.

- **Views:** by connection, by room, floor plan, columns. Under **Options**: devices that are asleep, movement,
  simple lines for a large home, a PC and its own Bluetooth as one (on by default; a ring and a small hexagon), and a PC
  and the nodes on its USB ports as one, drawn the same way (off by default).
- **Each device has a colour and a line of its own** along its whole way. The line says what carries it: long
  dashes Bluetooth Classic, short ones Bluetooth LE, a whole line USB, a double line a network cable, dots Wi-Fi,
  dash and dot a network of a kind Blueteeth can't tell (a TV box, a server of an older version). A weak signal is
  yellow. Blueteeth sees only what a PC or node itself uses, not a Wi-Fi bridge further along.
- **Devices that are asleep** (Options) have their last known path, paler and without movement, and say how long ago
  it was. Each server notes it every 5 seconds (`device-paths.toml`), so one that was off meanwhile knows an older one.
  A device never seen connected, and one whose node was removed, has none.
- **Choosing something** dims the rest, numbers the steps, and says "Network cable all the way", "Partly over
  Wi-Fi" or "Never goes over your network".
- **Movement:** on a timer (default), off, or **Real input**: `GET /api/v1/inputs` about 4 times a second, only while
  such a map is open, as counts per device. No key or button is in it.
- **Preview rebalance** (docs/clustering.md) shows before and after; nothing moves before **Begin rebalance**.
- **Floor plan:** rooms are rectangles on a grid of half metres; parts of the same room that touch are one. Nodes,
  PCs, TVs, consoles and devices are dragged in. Kept as `state.floor_plan`, shared by the cluster
  (`POST /api/v1/floor-plan`), for administrators. What isn't placed is drawn beside what it's connected to, or in
  a strip. The Coverage page uses the same plan (docs/coverage.md).

## 4. Workflows

### 4.1 First run
1. Service installed and started; tray icon appears.
2. Double-click → window opens on Home, which shows a setup checklist instead of the map until
   each step is done:
   - **The driver** found (usbip-win2, or on Linux `vhci-hcd` and the `usbip` tool), or how to
     install it.
   - **At least one node** connected (with "plug a node in by USB").
   - **Shared identity** set: the first node's address becomes the identity; later nodes are
     offered "Use the shared identity" (§4.6).
   - **Add your first device** → Add.
3. The checklist goes away once done, and comes back if a step stops being true. With a node but
   no device yet, it stands above the map.

### 4.2 Pair a device (built 2026-12-16, §6.4; was "Add")
1. **Add** → choose **which node scans** (default: all nodes at once; the one hearing it best
   pairs it). Toggle "Show non-controller devices".
2. "Put the device in pairing mode" with drawn hints for known families (hold Share + PS,
   Xbox's pair button, Joy-Con sync, Wii U Pro red button…).
3. Results appear live: name, kind icon, transport (Classic / LE), signal per node, "paired
   elsewhere?" hint. Unknown names show the address and class.
4. Pick one → **Pair**. Passkey devices show the code large, with "type this on the keyboard,
   then Enter". Progress shows each step (connecting, pairing, reading the device, presenting).
5. **Set up** (only what the family needs, all skippable):
   - name (prefilled), player slot (next free), presentation (default for the family);
   - Joy-Con: **single or pair** (if the other half is already paired, "Pair with Joy-Con (R)?"
     is the default, whichever node it's on);
   - keyboards and mice: nothing.
6. Done screen: what was paired, how it's presented, "synced to 2 nodes", **Add another**.

### 4.3 Forget (unpair) a device
Devices → device → **Forget device…** → confirm dialog naming the device and the consequence
("It will need pairing mode to connect again. Removed from all 2 nodes."), buttons "Forget
Pro Controller" / "Keep". Undo for 30 s restores the bond if the device hasn't paired elsewhere.
Built 2026-12-16 without the undo (§6.4).

### 4.4 Assign players
Built 2026-12-16 (`service/devices/src/players.rs`, the slot table, is the one source of truth).
- Players page: 4 or 8 slots. Click a slot, then a device: that pins it there (the device that
  had the number goes back to Auto). "Unpin" frees a pinned slot. Each device can be **pinned**
  to a slot (always player 2) or **auto**.
- **The rules, as built:**
  - A player is one gamepad, or a Joy-Con pair (one virtual controller, its halves maybe on two
    nodes). Keyboards, mice and devices without a gamepad profile never get a number.
  - A pinned device owns its slot whenever it's connected. A pin beyond the slot count (pinned to
    6 with 4 slots) plays as Auto. If the halves of a pair are pinned differently, the lower wins.
  - Auto devices take the lowest free slot when they connect, in connect order, and keep it.
  - **When a player leaves** (`players.on_leave`): `keep` (default) leaves the gap for the next
    to connect; `close` moves the Auto players above it down. Pinned players never move.
  - **A pinned device's slot, while it's asleep** (`players.pinned_away`): `hold` (default) keeps it
    empty ("held for DualSense (asleep)"); `lend` lets an Auto player use it, and when the pinned device wakes that player
    moves to the lowest free slot.
  - More players than slots: the extra ones get no number (the window lists them) and take a
    slot, in connect order, when one frees up.
  - A device away for its grace period (`roaming.grace_s`) keeps its slot, so a
    handoff between nodes doesn't renumber anyone.
  - **The computer's number** (added 2026-12-16, `service/devices/src/host_player.rs`): when Windows,
    Steam or a game sets an Auto player's lights to a player number, the player takes that
    number. Read from the virtual controller's output: the Xbox 360 ring (XInput, Steam), a
    DualSense's player LEDs, a Pro Controller's or Joy-Con's player lights. A DualShock 4 has only
    a light-bar colour, so it gives none. Pins win, as does a slot held for an asleep pinned device;
    an Auto player that had the number moves to the lowest free slot; if two get the same number,
    the first connected has it. `close` never moves a player off a number it was given. The
    Players page shows "auto, set by the computer". The number is forgotten when the device
    leaves, or when its virtual device is made afresh.
- **What a number does**, by presentation (sent once when a device connects or its number
  changes; a game that sets the lights afterwards wins):
  - Switch Pro Controller, Joy-Con (each half of a pair, and singles), Switch 2 controllers:
    player lights (1-4 light the first n; 5-8 the Switch's own patterns 1001, 1010, 1011, 0110).
  - DualSense: player LEDs (a PS5's patterns for 1-4; then all five, the outer two, the inner
    three, the left four) and the light bar colour. DualShock 4: the light bar colour. Colours:
    1 blue, 2 red, 3 green, 4 pink, 5 yellow, 6 cyan, 7 purple, 8 white. Rumble is untouched.
  - Xbox 360 presentation (Xbox, Wii U Pro, Steam and generic gamepads always; PlayStation and
    Switch controllers when set to it): the service attaches virtual devices exported around the
    same time (service start, a node coming up) in slot order, after a 300 ms quiet moment (1 s at
    most), so XInput's numbers usually match. XInput numbers controllers itself, so this is best
    effort. Switch and Wii U player lights follow the number Windows gives (its LED ring
    command); PlayStation light bars stay as the pad sets them.
  - Keyboards, mice: no number.
- State: `GET /api/v1/state` gives `players` = `{slots, on_leave, pinned_away, assigned, names,
  live, unnumbered}`: `assigned`/`names` are the pinned devices by slot; `live` is who has each
  slot now (`{address, addresses, name, connected, pinned, held, lent_by}` or null; `held` for a
  slot kept for an away pinned device, `lent_by` the away pinned device whose slot an Auto player
  borrows); `unnumbered` lists players without a slot. Each device has `player_slot` (n or null;
  a pair's halves share one). Player settings apply at once.
- A device borrowed for a test (`/devices/<address>/borrow`) stays a player where it was: the server
  lending it (the settings' `lent`) keeps its virtual device, so Windows and games keep its number,
  and its slot. A Joy-Con pair keeps the slot but is plugged in afresh when it's back. Both servers,
  and the one with the node, need this version.

### 4.5 Joy-Con: together or on its own
- Per Joy-Con setting **Joy-Con**: **Together** (with the other half, default; stored `pair`) or
  **On its own** (sideways; stored `single`). The global default for new Joy-Cons is **Joy-Con
  halves: Together / On their own**. Home shows each half's battery, "L 60% · R 55%".

- **The Devices table (owner, 2026-12-24).** No device is open at first. A row opens its details beside the table,
    which keeps name, status and battery; ✕, Esc or the row closes them. Search and the finer filters (type, room, PC,
    low battery) show from eight devices. Rows hold their order until the sorting or a filter changes, or the page is
    opened again. Filters and sorting are kept in the browser, the search isn't. Up to 940 px wide the details take the
    page; on a phone each device is a short stacked row.
- **Battery on the Devices page (owner, 2026-12-24).** Each device's level in the list and its details; asleep, the
  last one known, dimmed, with its age. The service keeps it in `device-batteries.toml` and the servers tell one
  another (`service/src/web/batteries.rs`; the state's `last_battery`).
- The two halves of a pair can be connected through **different nodes** (built 2026-12-16):
  classic Joy-Cons page the shared Bluetooth address and the first node to answer wins, so the
  halves of a set often land on different nodes, and a half can drop and come back through
  another. The pair is one virtual device; each half's reports reach it from its own node, and
  the host's output (rumble, player lights, subcommands) goes to each half through its own node.
  A half that drops and comes back, through any node, rejoins its pair; while it's away the
  other half keeps the device. Joy-Con pairs are never held by the grace period.
- **Together with** (per Joy-Con, shown when "Together" is chosen; `joycon_partner`, built 2026-12-16):
  **Automatic (the most recently connected)** (default), or any Joy-Con of the other side the
  service knows, connected or remembered, labelled by name and short address and whether it's
  connected. Below it: "Together with Joy-Con (R) …00:D3, connected in Bedroom", or what it's waiting
  for. The rule (`service/devices/src/profile/switch/partners.rs`):
  1. a chosen partner, its own or a Joy-Con's that chose it (a choice works both ways): it joins
     only that one, if it's connected in pair mode and not waiting for or paired by choice with
     a different one; if an automatic match has it, it takes that place and the displaced half
     waits alone (or joins another by this rule);
  2. automatic: the Joy-Con of the other side in pair mode that waits alone and has neither
     chosen another nor been chosen by another; its last partner first, else the most recently
     connected;
  3. else it waits alone, as a pair device of one, for its partner to join it.
  State: each Joy-Con in `GET /api/v1/state` has `pair_with` (its partner now, on any node) and
  `joycon: {side: "left"|"right", choices: [{address, name, connected}]}`; the setting is
  `PATCH /api/v1/devices/{addr}` `{"joycon_partner": "" | "AA:BB:CC:DD:EE:FF"}` (an address, not
  its own; 400 otherwise).
- Single sideways: SL/SR become shoulders, the stick turns 90°, presented as a Pro Controller
  (Steam: "Joy-Con (L)" layout) or Xbox 360, chosen in the presentation setting (built: the
  stick becomes the Xbox left stick, SL/SR the bumpers).
- Same for Joy-Con 2.
- Changing the mode or the partner takes effect **now**: the virtual device(s) are replaced
  (built 2026-12-16), on whichever nodes the halves are. Pair → single: the pair device is
  unplugged, the half gets its own, and the other half waits alone (or joins another waiting
  half by the rule). Single → pair: the half is presented as on connect, joining by the rule. A
  new partner: the pair is split and both are presented again, so each pairs by the rule.

### 4.6 Add a node
A blank board is flashed first (§4.7). Plug it in → Nodes shows "New node, not set up" → **Set up**: name/room, use the shared
identity (copies address, LE root keys and all bonds; takes a restart of the node) → done.
Removing a node: **Retire node…** wipes the identity and bonds from it.

### 4.7 Flash a new node (Nodes → Set up and update)
The service carries the node firmware (`blueteeth-node-<version>.uf2`, built for the Pimoroni Pico
Plus 2 W) inside its install.
1. **Check the board**: Pimoroni Pico Plus 2 W; others aren't supported yet.
2. **Hold BOOTSEL and plug it into this PC** by a data USB cable (a drawing shows where the
   button is). The board appears in boot mode.
3. **Flash it**: the service sees an RP2350 in boot mode (USB 2E8A:000F), shows its serial and
   flash size, and offers "Flash Blueteeth 0.7.0". Nothing is written until the user says so.
   Flashing uses picotool-style loading over USB (or copies the UF2 to the boot drive).
4. **Wait for it to restart** (~20 s), with a progress bar and "don't unplug it".
5. **Give it the shared identity**: hands over to Nodes → Set up (§4.6).

By hand, as a fallback: save the `.uf2` from the page and drag it onto the `RP2350` drive.
Troubleshooting lines for "no drive appears" (cable, port, hold BOOTSEL until fully plugged).

**Updating existing nodes:** each node shows its version against the bundled one, with
**Update**. The service sends `REBOOT_BOOTLOADER`, so nobody touches BOOTSEL; the node's devices
drop for ~10 s and may reconnect in another room meanwhile. A setting chooses **Ask me** (default),
**Update when idle** (no devices connected) or **Never**. **Flash a file… (.uf2)** for development
builds checks the file is built for this board and is Blueteeth firmware first.

### 4.8 Move a node to Wi-Fi (next work, §7)
Nodes → node → **Connection: USB → Wi-Fi** → network name and password (sent over USB once,
stored on the node) → the node joins, the service finds it (mDNS) and they verify each other
with the pre-shared key made at this step → "Unplug from the PC; power it from any USB
charger".

### 4.9 Something doesn't work
- Every device row and node card has a status line in words ("Connected to Living room, 3
  reports dropped in the last minute") and a **Diagnose** button: runs checks (node reachable,
  driver attached, last error), shows the result inline with a fix.
- Log page filters to that device. **Save diagnostics** writes a plain text file (log, config
  without secrets, node and device status) for a bug report (built 2026-12-16; a text file, not
  a zip, so no new crate and the owner can read it before sending; §9).

## 5. Settings catalog

Scope: G global, N node, D device (D* = device, with a global default in Settings).
Applies: now, conn (next connect), restart (node restart).

### 5.1 Devices (per device)

| Setting | Scope | Values | Default | Applies |
|---|---|---|---|---|
| Name | D | text | the device's own | now |
| Presentation | D* | native (as itself / wired form) · Xbox 360 · passthrough | native for families, Xbox 360 for generics | now (a connected device is plugged in again in Windows, built 2026-12-16) |
| Player slot | D | auto · 1-8 pinned | auto | now |
| Joy-Con (Together · On its own) | D | pair · single | pair | now |
| Together with (Joy-Con partner) | D | automatic · a Joy-Con of the other side (address) | automatic | now |
| Face button layout (Nintendo → Xbox) | G | by position · by label | by label (owner, 2026-12-24; by position until 0.8.0) | now (built 2026-12-16; one setting for all) |
| Stick dead zone | D* | 0-30 % | 0 (the host's own) | now (built 2026-12-16) |
| Trigger as button threshold | D | 0-100 % | 50 % | now |
| Rumble strength | D* | 0-100 % | 100 % | now (built 2026-12-16) |
| Gyro | D | on · off | on | now |
| Icon and colour | D | an icon; one colour (presets or any) or a gradient: 2 to 8 colours, each at a place, and a direction in degrees. Kept apart from the device's settings (`web/looks.rs`): Home Assistant and versions before 0.9.8 get the first colour. A Joy-Con half is drawn as one; used together, both halves side by side, each in its own colours, and the pair's page changes either | auto, none | now |
| Lights / light bar | D | from player slot · colour · off | from slot | now |
| Battery warning | D* | off · 10 % · 20 % | 20 % | now |
| Allowed nodes | D | all · chosen nodes | all | now |
| Preferred node | D | none · a node | none | conn |
| Move mid-session | D | Default · Always · Never | Default (its type's switch) | now (built 2026-12-16, nodes 0.11.18) |
| Disconnect after idle | D* | never · 5-120 min | 15 min (controllers), never (keyboards) | now (built 2026-12-16) |
| Wake PC from sleep | D | on · off | off | restart |

The page also shows the device's **Type** (Mouse, Keyboard, Controller or Other device, as the
nodes judge it from its report descriptor; "Not known yet" before it first connects), next to
Move mid-session, with a line saying what that means now (moving off in Settings, its type's
switch, its own choice) and, while moving is on, which connected nodes' older firmware moves
every device whatever it says (`docs/room-choosing.md`, "By device type").

Actions: **Reconnect**, **Reconnect Bluetooth**, **Identify** (rumble or blink), **Diagnose**,
**Forget device…**. Built 2026-12-16 (`service/src/web/reconnect.rs`, `service/src/web/devtools.rs`).

Controller tuning, as built (2026-12-16, `service/devices/src/profile/tuning.rs`): one shared cell per
device address, set from the settings at every change, so each applies at once (no rebuild)
and survives the grace period. The device's own `deadzone`, `rumble` and `idle_minutes` (the
Devices page's Tuning list; unset follows `controllers.*`, and isn't written to the file)
override the defaults; face buttons are only global.
- **Dead zone:** radial, rescaled so full deflection still reaches full. On the Xbox 360
  presentations it's applied to the converted report; on a native DualShock 4 or DualSense to
  the wired report's sticks; on a native Switch controller inside the Pro Controller with each
  stick's calibration. Never in passthrough (or the native Xbox, Steam and generic pads, which
  already present as Xbox 360 and get it on the converted report).
- **Rumble strength:** scales what the host asks for before it reaches the controller: the
  Xbox report's motors, DS4/DualSense motor bytes, each Switch HD rumble frame (both bands'
  amplitudes, frequencies kept), Steam's motor speeds; Wii U's on/off motor is off at 0 %.
  Identify ignores it.
- **Face buttons:** Switch and Wii U pads shown as Xbox 360 only. By label (the default since
  0.9.0; settings saved before keep theirs): A↔B and X↔Y are swapped, so A is A. By position: the
  right button (Nintendo A) is Xbox B.
- **Disconnect after idle:** only devices whose controls Blueteeth reads (converted gamepads);
  keyboards, mice and passthrough never. A control counts when a button changes, a stick moves
  more than 1/16 of its travel or a trigger 16/255; repeated reports and battery don't. After
  N minutes the service sends `DEV_DROP` once per connection (node firmware 0.11.1; older nodes
  are logged once); the disconnect is released normally, not held for the grace period.

- **Identify:** `POST /api/v1/devices/{addr}/identify` → 202 `{"identifying": true,
  "ms": 300}`, 404 if not connected, 409 if Blueteeth can't rumble it (passthrough, generic
  gamepads; the device's `identify` in the state). The node's thread rumbles it for 300 ms at
  a fixed strength (200/255) through its own output path, native or Xbox 360, and lights what
  it can: a PlayStation light bar white (DualSense: also all five player LEDs), a native
  Switch controller's four player lights, a Wii U pad's four LEDs; then shows the player number
  again.
- **Diagnose:** `GET /api/v1/devices/{addr}/diagnose` (404 if not connected), polled four times
  a second while its panel is open: the device's state entry plus `node_name`, `link`,
  `round_trip_ms`, `last_input_s` (since a control last changed) and `controls` (buttons held by
  Xbox name, sticks, triggers, as Windows gets them after the dead zone and face buttons;
  `null` for passthrough). Read-only.

- **Reconnect** ("Unplugs and plugs it back in, in Windows. Bluetooth stays connected."):
  `POST /api/v1/devices/{addr}/reconnect` → 202 `{"reconnecting": true}`, 404 if it isn't
  connected. The device's node thread removes its virtual USB device and exports a freshly built
  one (the current presentation and Joy-Con mode); either half of a Joy-Con pair rebuilds the
  pair (the other half by its own node, if it's on another). For a game that lost the controller, or a stuck driver. The same rebuild runs by itself
  for each connected device whose presentation, Joy-Con mode or partner, or pass-through changes (its own
  setting or the defaults); devices the change doesn't affect are left alone.
- **Reconnect Bluetooth** ("Drops the Bluetooth link so it connects again. Some controllers
  switch off instead; press their home button."): `POST /api/v1/devices/{addr}/reconnect-bluetooth`
  → 202, 404 if not connected, 409 "Update the node first…" if its node is before firmware
  0.11.1. Sends `DEV_DROP` (tunnel §16); the disconnect that follows is held for the grace
  period whatever its reason (Joy-Con pairs and passthrough excepted, as always), so a game
  keeps the controller if it comes back in time. Enabled only when the device's
  `reconnect_bluetooth` is true (connected, node on 0.11.1+; otherwise "Needs node firmware
  0.11.1"). Progress is the device's `bluetooth_reconnect` in the state: `asked`, `dropped`
  (waiting), `away` (not back within the grace period), `back`, `not_connected` (the node's
  `DEV_DROPPED` status 1), for a minute.

Read-only detail: address, transport, IDs (VID:PID), firmware family, node now, signal now and
history, report rate, dropped reports, latency through the tunnel, battery, virtual device
(bus id, presented as), paired on (date, node).

Presentation, as built (2026-12-16, `service/devices/src/profile`): **Xbox 360** applies to
PlayStation (DualShock 4, DualSense, Edge) and Switch controllers (Pro Controller, Joy-Con
pair, single sideways Joy-Con, Switch 2 pads); each becomes a wired Xbox 360 controller
(045E:028E, XInput). Buttons by position (cross/B south → A, circle/A east → B, square/Y west
→ X, triangle/X north → Y); Share, Create and the touchpad click → Back, Options/Plus → Start,
PS/Home → Guide, Minus → Back, Capture → nothing; ZL/ZR are full-or-nothing triggers;
Switch sticks are scaled with each stick's own calibration. Host rumble goes to the pad's
motors (PlayStation) or becomes HD rumble, the strong motor at 160 Hz and the weak at 320 Hz
(Switch). Motion, touch, lightbar and adaptive triggers are lost. A Joy-Con pair is presented
as its first half chose (a different choice on the second half is logged). Xbox, Steam, Wii U
and generic gamepads already are Xbox 360 controllers: the page shows "Xbox 360 (native)" and
Passthrough only. Keyboards, mice and other non-gamepads get no choice; a stored `xbox360`
is treated as native. The service says which applies per device in `GET /api/v1/state`
(`xbox360`: `available` · `native` · `none`, `unknown` before it connects).

### 5.2 Players (global)

| Setting | Values | Default |
|---|---|---|
| Slots | 4 · 8 | 4 |
| When a player leaves | keep numbers · close gaps | keep numbers |
| A pinned device's slot, while it's asleep | hold · lend | hold |
| Light colours per slot (PlayStation) | colour per slot (not a setting yet: fixed, §4.4) | blue, red, green, pink, yellow, cyan, purple, white |
| Attach order follows slots (Xbox 360) | on · off (not a setting yet: always on) | on |

### 5.3 Pairing (global)

| Setting | Values | Default |
|---|---|---|
| Scan time | 10-60 s | 20 s |
| Which nodes scan | all · this node | all |
| Show non-controllers in scan | on · off | on |
| Standalone pairing (BOOTSEL on a node) | on · off | on |
| Accept unknown devices reconnecting | on · off | off |

### 5.4 Roaming and signal (global, with per-node overrides)

From plan §3.4.

| Setting | Scope | Values | Default |
|---|---|---|---|
| When a device wakes near two rooms (Bluetooth LE): Strongest signal · First to answer | G | on · off (first come) | on |
| Listen for | G | 50-500 ms | 150 ms |
| If the signal is weak, wait up to | G | Off, 0.1-3 s | 1.5 s |
| Count it as weak below | G | −100 to −40 dBm | −75 dBm |
| Better by at least | G | 0-20 dB | 6 dB |
| Prefer the room it used last | G | on · off | on |
| Drop a weak new Classic Bluetooth link / Weak means below | G | off · -100 to -50 dBm (stored -127..0, 0 = off) | -85 dBm |
| Weak link check time | — | fixed by firmware 0.11 at 1.5 s (`check_ms` kept, unused) | 1.5 s |
| Deny after weak drop | G | 1-60 s (stored 1-255) | 10 s |
| RSSI offset (placement correction) | N | -20 to +20 dB | 0 |
| Weak-link handoff while connected | G | off · on: below -100..-50 dBm, for 1-30 s, cooldown 5-120 s | off (-80, 3 s, 30 s) |
| Which types move: Mice · Keyboards · Controllers · Other devices | G | on · off each (node key 0x0E, firmware 0.11.18) | all on |
| Grace period after a handoff or lost link | G | off · 2 · 5 · 10 s | 5 s |

Built 2026-12-16 (service side of firmware 0.11, `docs/room-choosing.md` "Service 0.11
side"): Nodes → **Choosing a node** has all of these; the Signal page links there (its own panel went on
2026-12-31: the same settings in two places). Applies at once; keys 0x04–0x08 go to every 0.11 node.

The Signal page draws each threshold on the chart it changes, so the effect is visible.

### 5.5 Nodes (per node)

Built 2026-12-16 (§6.4): Room name, Signal correction (−20 to 20 dB, service-side), Most devices
at once (1–8; the node lists its own value and cap: 0.10 nodes default to 4 and hold 6), Status
light On · Quiet · Off, Identify and Restart. Bluetooth transmit power shows only if the node
lists it; Pico nodes never do (the CYW43439 can't). The rest of this table isn't built.

**Last seen** (an offline node only): the card says "Last seen 2 h ago" (the exact date, time and
zone as the time's title), and the node's page "Last seen 23 Dec, 14:05 by DESK-PC over Wi-Fi, at
192.168.1.60:51234" in the viewer's local time: "by this PC" for this server, "on COM9" for a
serial node, "over USB" for a plain USB node, "through its own Bluetooth adapter" for a PC's own
adapter, and "by a server that has left the cluster" when that server was removed. A node never
seen since this was added shows nothing. The record is in the cluster's table (docs/clustering.md,
Known nodes), so every server shows it. The offline reason follows the node's last link ("Offline:
can't reach it over Wi-Fi" for a Wi-Fi node).

**Status light** On · Quiet · Off (Quiet built 2026-12-16, node firmware 0.11.18, §13 key
`0x02` = 2, applies now), hint "Quiet: solid while a device is connected, otherwise off with a
short blink every few seconds. It still blinks fast while pairing and for Identify." (Solid while
connected from node firmware 0.11.25; before, Quiet stayed off with its blink.) (Nodes have no error blink, so the hint doesn't promise one.) The light is the CYW43's GPIO, which can't dim,
so Quiet replaces the Dim the plan had. Older nodes skip 2: Quiet is greyed out with "Needs node
firmware 0.11.18" (also as its tooltip) and the service refuses it with 409.

**Status page** On/Off (built 2026-12-16, node firmware 0.11.15, §13 key `0x0C`, applies now; off
by default from firmware 0.14.8, since anyone on the network can read it):
the node's own read-only page, hint "A small read-only page at http://<its Wi-Fi address>/
showing this node's room, Wi-Fi and devices." (the address only when the node is on Wi-Fi and
reports it), and an "Open http://…/" link while it's on. Older nodes don't list the key: the
switch shows Off, disabled, with "Needs node firmware 0.11.15 — update it from the Firmware
page." The **room name** also goes to the node (key `0x0D`) for that page: when it lists its
settings (after SYNC, so at every connect) and its value differs, and at once when the owner
renames it. No name sends an empty one (the page then says "Blueteeth node <last 4>"). It's cut to
32 bytes where a character starts (and a space the cut leaves at the end dropped); a node that
skips it isn't sent the same name again until it reconnects. Nodes before 0.11.15 don't list
`0x0D` and are sent nothing.

| Setting | Values | Default | Applies |
|---|---|---|---|
| Name / room | text | "Node" + serial end | now |
| Connection | USB · Wi-Fi | USB | restart |
| Max devices | 1-5 | 5 | now |
| Fallback keyboard and mouse (no service) | on · off | on | restart |
| Status light | on · quiet · off | on | now |
| Bluetooth transmit power | low · normal · high | normal | restart |
| Scan duty (LE) | power-saving · normal · fast | normal | now |
| Icon and colour | an icon (rooms, node kinds, some of the devices'), a colour (presets or any); shown wherever the node is, on every server | node, none | now |
| Firmware updates (global) | ask me · when idle · never | ask me | — |

Actions: **Identify** (blink), **Restart**, **Update firmware** (opens Nodes → Set up and update), **Use the shared address**, **Retire node…**.

Read-only: serial, firmware, protocol, uptime, devices, frames/s and drops, USB or Wi-Fi link
quality, temperature if available.

### 5.6 Network (next work; settings to have)

| Setting | Scope | Values | Default |
|---|---|---|---|
| Allow nodes over Wi-Fi | G | on · off | off |
| Network name and password | N | text, secret | — (entered per node, stored on the node) |
| Find nodes by | G | mDNS · fixed addresses | mDNS |
| Fixed node addresses | N | IP:port | — |
| Service port for nodes | G | 1024-65535 | 47130 (to choose) |
| Node security | G | pre-shared key per node (made at setup) · TLS (later) | pre-shared key |
| Wi-Fi power saving on nodes | N | off · on | off (latency) |
| Bluetooth/Wi-Fi coexistence priority | N | Bluetooth first · balanced | Bluetooth first |
| Latency alarm | G | 5-50 ms | 15 ms (built 2026-12-16: a node whose best ping round trip is over it has `latency_warning` in the state, shown as slow on Network and Home; what inputs really take, and stutters, are in docs/wifi-latency.md) |
| On network loss | G | keep devices for N seconds · drop at once | keep 5 s (the Network page points to Choosing a room's grace setting, which does this) |
| Open this window from other PCs, phones and tablets (Network → Access) | G | off · on (with sign-in) | off (built 2026-12-16, docs/lan-window.md: HTTPS on port 47801 with a self-signed certificate whose fingerprint the Network page shows; a 6-digit code from Network → "Sign in a phone or tablet" gives a 30-day session; "Signed-in phones and tablets" listed with Remove; pairings files, reset, flashing boards, computers and signing keys stay on this PC) |

### 5.7 General

Built 2026-12-16 in the tray (`tray/src/settings.rs`, `tray/src/notify.rs`): Start with Windows,
Open the window on start, Window opens in, Notifications, and the controller default "Warn when
battery is below" (0/10/20 %), which notifications use.

- **Open the window on start:** once per tray start, at the first poll the service answers (a
  service that starts later still counts). "First run" means the tray's first start ever on
  this account, noted in `%LOCALAPPDATA%\Blueteeth\tray-first-run-done` whatever the setting.
- **Window opens in:** the tray's Open Blueteeth, Add device… and double click follow it; the app
  window needs Edge and falls back to the default browser.
- **If a window is already open** (`general.reuse_window`, per server): they bring it to the front, or open another.
- **Notifications** are Windows toasts, shown through Windows PowerShell (no extra crate), named
  "Blueteeth" (`HKCU\Software\Classes\AppUserModelId\Blueteeth.Tray`, written by the tray). While
  they are on, the tray also reads `GET /api/v1/state` every 2 s. Settings → General has a
  master switch and one switch per kind under it, all off by default (owner, 2026-12-17; a
  settings file from before reads as all off): a device connects or disconnects · a device's
  battery is low (below the warning level; 15 % if that is off; once until it rises 5 points
  above) · a node's firmware update fails · the service stops answering (two missed polls) · a
  phone or tablet signs in · a new version is out. A node or server going offline is never a
  notification (owner, 2026-12-17): the window shows it. Each switch is per server, so it
  follows "Change settings for". Only changes between polls show, never how
  things stood at start; one per device, node or the service a minute; the same text twice
  (a Joy-Con pair) once; more than three at once as one summary.

| Setting | Values | Default |
|---|---|---|
| Start at sign-in (tray) | on · off | on |
| Open the window on start | always · first run · never | first run |
| Theme | dark · light · system | system (dark if unknown) |
| Notifications | master switch, then one switch per kind | all off |
| Window opens in | app window · default browser | app window |
| If a window is already open (Windows) | show that one · open another | show that one |
| Log level | normal · detailed | normal (built 2026-12-16, Advanced: detailed adds the service's debug lines at once; keys, passwords and the window token are never in any line) |
| Keep logs for | no files · 1-30 days | 7 days (built 2026-12-16, Advanced: a file a day, `blueteeth-YYYY-MM-DD.log` in UTC dates, under `%ProgramData%\Blueteeth\logs\`; older deleted; the 500-line ring stays) |
| Check for updates | on · off | on |
| Language | English (more later) | English |

Advanced (behind "Show advanced", in the same page):

| Setting | Values | Default |
|---|---|---|
| USB/IP port | 1024-65535 | 3240 (shown, fixed at 3240/47800 for now: the USB/IP server and the tray would have to follow) |
| Read reports at connect (GET_REPORT) | on · off | on |
| Passthrough these devices | VID:PID list | — (today's `--passthrough`) |
| Rumble refresh rates per family | ms | family defaults |
| Export / import bonds | file, encrypted with a passphrase (built, §9) | — |
| Reset to defaults | everything at once (built, §9; per section later if wanted) | — |

## 6. Data the page needs from the service

### 6.1 API (JSON over HTTP on 127.0.0.1)

| Endpoint | Gives / does |
|---|---|
| `GET /api/state` | nodes, devices, players, setup checklist: everything for Home in one call |
| `GET/PATCH /api/devices/{addr}` | device detail and its settings |
| `POST /api/devices/{addr}/forget`, `/reconnect`, `/reconnect-bluetooth` (built, §5.1), `/identify` | actions |
| `POST /api/scan`, `DELETE /api/scan` | start / stop a scan on chosen nodes |
| `POST /api/pair` | pair a scan result; progress and passkeys come as events |
| `GET/PATCH /api/players` | slots |
| `GET/PATCH /api/nodes/{serial}` | node detail and settings; `/restart`, `/identify`, `/update` |
| `GET/PATCH /api/settings` | global settings |
| `GET /api/log?device=&node=&level=` | log lines |
| `GET /api/events` | server-sent events: device up/down, signal samples, scan results, pairing progress, stats every second |
| `POST/DELETE /api/v1/lan/code`, `DELETE /api/v1/lan/sessions/{id}` (built, this PC only); `POST /api/v1/lan/sign-in`, `/sign-out` (built, other devices only) | opening the window to other devices (docs/lan-window.md); the state's `lan` says whether it is open, its addresses, certificate fingerprint and, on this PC, the signed-in devices |

### 6.2 New tunnel messages this needs (plan §4.3 lists most)

| Need | Message |
|---|---|
| Scan from the page | `SCAN_START` / `SCAN_STOP`, `SCAN_RESULT` (with RSSI) |
| Pair from the page | `PAIR(addr)`, `PAIR_PROMPT`, `PAIR_INPUT`, `PAIR_RESULT` |
| Forget | `BOND_DELETE` |
| Signal of connected devices | `LINK_QUALITY` every second (built: firmware 0.9.5, service §6.3) |
| Node settings | `NODE_CONFIG` (name, power, light, max devices) |
| Identify | `IDENTIFY` (node LED) |

Until those exist, the page shows the parts it can and says what's missing ("Scanning from the
window needs node firmware 0.8").

### 6.3 Signal (built 2026-12-16)

- Nodes on firmware 0.9.5+ send `LINK_QUALITY` (0x24, `protocol/tunnel.md` §11) once a second per
  connected device: dev, rssi i8 dBm, 127 = no reading.
- The service keeps each device's last 10 minutes per node (`service/src/web/signal.rs`), keyed by
  Bluetooth address so a controller's history carries on across nodes and reconnects. Bounded: at
  most 600 readings per device per node, older than 10 min dropped, devices unheard for an hour
  forgotten, at most 64 devices and 8 nodes per device; 8 bytes per reading.
- `GET /api/v1/signal?device=AA:BB:CC:DD:EE:FF` (token as other GETs) →
  `{"device", "window_s": 600, "now": unix ms, "nodes": [{"node": serial, "points": [[unix ms, dBm], …]}]}`.
  For a device on another server's node, that server is asked too and its readings are added, moved
  to this one's clock by `now`. The window keeps the live readings an answer doesn't have.
  The Signal page polls it every 3 s while it's open (not while the window is hidden); the 1 Hz
  history isn't pushed through the state stream.
- The state's `devices[].rssi` is the latest reading from the device's current node, if it's under
  5 s old (else `null`); other pages use it (Devices list and spark line, Home).
- `features.signal` is `true`. For a device whose node is older than 0.9.5 the page says
  "Node X needs firmware 0.9.5 for signal readings — update it from Nodes → Set up and update".
- Demo (`?demo`): readings for devices on the Living room node (0.9.5); the Xbox controller's
  history shows it leaving the Living room, then the Bedroom node (0.9.2) needs an update — updating
  it from Nodes → Set up and update starts its readings.

### 6.4 Pairing, bonds, forget and node settings (built 2026-12-16)

Tunnel `protocol/tunnel.md` §12–13, node firmware 0.10. Older nodes answer `ERROR`; the window
says "Needs node firmware 0.10 — update it from Nodes → Set up and update".

- **Pair page** (`#/pair`, nav "Pair"; `#/add` redirects). Start looking sends `SCAN_START` to
  the chosen nodes (all by default). Results merge by address with each node's signal (127 = no
  reading, shown as —), sorted by the strongest after each node's signal correction; the list
  shows controllers unless "Show keyboards, mice and other devices" is ticked (class of device /
  appearance). Pair sends `PAIR` to the chosen node, or the one hearing it best. Steps, passkey
  prompts (shown large; confirm yes/no; or a field for the device's passkey), Cancel at any time
  (`PAIR_INPUT` reject → status 6), and the result in plain words. Done: what was paired, the
  address its bond is under (an LE device's identity address), "copied to N other nodes" (not
  for Switch 2 controllers, which don't bond), Pair another / Set it up.
- **What a search found doesn't stay** (owner, 2026-12-23): the list goes a minute after the search,
  or the last pairing from it, is over (`RESULTS_KEPT`), on each server by itself. Until then every
  device in it can be paired, also one last heard over 30 s ago (by the node that heard it last). Clear does it at
  once on every server (`DELETE /api/v1/scan/results`), which operators on phones may too.
- **Bond sync.** The master copy is `bonds.bin` in the secrets folder next to the identity keys
  (same folder and permissions as `keys.rs`; never in `config.toml`, logs, the window or the API;
  not encrypted at rest yet: DPAPI needs `unsafe` or a new crate). After each SYNC the service
  asks `BONDS_GET`, keeps records it lacks, and pushes the ones the node lacks; a new pairing is
  pushed to every other connected node. A node that already had a record for an address keeps
  its own (re-paired there) and the master copy follows it. Devices shows "Paired on N of M
  nodes".
- **Forget.** `BOND_DELETE` to every connected node; the record leaves the master copy, and the
  address goes on a pending list so offline nodes get the delete when they reconnect (and their
  `BONDS_GET` doesn't bring it back). The device's own settings are dropped too. In a cluster every
  server does the same for its own nodes, for a device without a bond (a Switch 2 controller) too,
  and one that was off does it when it's back.
- **Node settings** (the node's own page): from the node's `NODE_SETTINGS`; only listed keys
  show. Room name and Signal correction are service-side (config.toml `[nodes.<serial>]`).
  Signal correction is used when choosing the node that pairs; nothing else picks nodes by signal
  yet, so roaming doesn't use it.
- **API** (same host/origin/token checks as the other POSTs):
  - `POST /api/v1/scan` `{"nodes": [serial…] | null, "seconds": n?}` →
    `{"scanning", "seconds", "nodes", "skipped": [{"node", "why"}]}`; `DELETE /api/v1/scan`.
  - `POST /api/v1/pair` `{"address", "node"?}`; `POST /api/v1/pair/input`
    `{"answer": "accept"|"reject"|"passkey", "passkey"?}`; `DELETE /api/v1/pair` clears a finished
    pairing or cancels one under way.
  - `POST /api/v1/devices/<addr>/forget` → `{"forgotten", "nodes_now", "nodes_later"}`.
  - `POST /api/v1/nodes/<serial>/settings` with any of `name`, `signal_offset_db`, `max_devices`,
    `status_light`, `tx_power_dbm`, `status_page` → `{"applies": "now"|"restart"}`;
    `POST /api/v1/nodes/<serial>/identify` `{"seconds"?}`, `/restart`.
  - State: `pairing: {scan, pair}`; `nodes[].pairing`, `.settings {supported, keys, …,
    status_page (null when not listed)}`,
    `.signal_offset_db`; `devices[].paired {on, of}`. `features.pairing`, `.forget`,
    `.node_settings` are true.
- **Demo** (`?demo`): seven fake devices appear during a scan with wandering signals (a speaker
  with no reading that refuses), a keyboard showing a passkey, a remote asking to confirm one;
  forget; Living room on 0.10 with settings, Bedroom needing the update (updating it adds pairing
  and settings).

## 7. Network implementation (next)

Plan §4.1's later option, now next. Needs, in order:
1. **Measure** Wi-Fi/Bluetooth coexistence on the CYW43439: M3a capacity and M3b latency with
   Wi-Fi on, idle and busy. This decides whether Wi-Fi is viable at all.
2. **Transport:** the tunnel frames over TCP (they already carry length and CRC). One TCP
   connection per node; the service listens on the node port; nodes connect out (simpler through
   firewalls).
3. **Discovery:** nodes announce `_blueteeth._tcp` over mDNS; fixed addresses as a fallback.
4. **Trust:** a per-node pre-shared key made while the node is on USB, used for a
   challenge-response and to encrypt the link (AES-CCM or ChaCha20-Poly1305 on the node; TLS
   later if mbedTLS fits). The tunnel is never open on the LAN without it.
5. **Provisioning** Wi-Fi credentials over USB (a new tunnel message), stored on the node.
6. **Behaviour on loss:** devices stay presented for a grace period so a short Wi-Fi drop
   doesn't unplug controllers mid-game.

The Network page and node "Connection" setting above are its UI.

### 7.1 Design as built (2026-12-16)

- **Wi-Fi join (done, firmware 0.8.0):** the node stores one network in flash (TLV tag `RWIF`)
  and joins it at start with power saving off; console `wifi`, `wifi join <name>`, `wifi forget`.
  The password is never echoed, printed or sent off the node.
- **Finding the service:** nodes connect out to the service on TCP port 47130. The service's
  LAN address is given to the node while it is still on USB, and the service also sends an
  authenticated UDP broadcast every few seconds so a node follows an address change. No mDNS
  needed on either side.
- **Trust:** at setup over USB the service makes a random 256-bit key for that node; both keep
  it (node: flash; service: `%ProgramData%\Blueteeth\secrets\`, never in `config.toml` or logs).
  Each TCP connection starts with a nonce exchange; session keys come from HMAC-SHA256 over both
  nonces; every frame is then sealed with ChaCha20-Poly1305 and a counter nonce. A frame that
  fails to open closes the connection. Node side uses the Pico SDK's mbedTLS.
- **Service crates (approved 2026-12-16):** `chacha20poly1305`, `hmac`, `sha2` (RustCrypto)
  and `getrandom` for keys and nonces.
- **Scan for networks (done, node 0.8.3):** the Wi-Fi form lists the networks the node can see;
  typing a hidden network's name stays possible. Joins try WPA2, WPA2/WPA3, then WPA3 (0.8.5).
- **Measurement (M3c):** Bluetooth report latency with Wi-Fi off, joined and idle, and joined
  and busy, before the tunnel moves to Wi-Fi for real.
- **First measurement (2026-12-16, node B, firmware 0.8.8, Xbox controller over BLE, PC also on
  Wi-Fi).** Bluetooth to service, from `--stats`:

  | Link | Median | p95 | Worst |
  |---|---|---|---|
  | USB | 0.4 ms | 1.0 ms | 2.6 ms |
  | Wi-Fi | 16 ms | 45 ms | 90 ms |

  Pings: PC → router 2–4 ms; PC → node B 5–149 ms with the controller on, 4–162 ms with it
  off. So the delay is on the router ↔ node hop, and not caused by controller traffic. The
  owner accepted this for now. Suspects, not yet told apart: the CYW43 still in power saving
  (0.8.8 turns it off after joining and prints the mode, but this wasn't checked on the
  console), or the node's continuous Bluetooth LE scanning taking the shared antenna. Test:
  with the node on USB (Wi-Fi stays up), read the mode on the console and ping with
  `radio off` and `radio on`.

## 8. Building it (later, after review)

- Service side: an HTTP server and the tray icon need crates. Candidates to **discuss first**
  (project rule): `tiny_http` or `axum` (HTTP), `serde`/`serde_json`/`toml` (data),
  `tray-icon` (tray, Windows and Linux). The page itself is plain HTML, CSS and JavaScript
  modules served from the binary, no build step.
- Font: Inter, served locally; license to check (the Antsible handoff notes it isn't checked).
- Phases: (1) read-only Home, Devices, Nodes, Firmware from today's data; (2) settings that exist now
  (presentation, passthrough, Joy-Con mode, players); (3) pairing and forget (built 2026-12-16,
  §6.4); (4) Signal (built 2026-12-16, §6.3); (5) Network with the Wi-Fi work.

## 9. To-do (owner requests, not started)

- **Removing a node while it is paired causes some confusion (owner, 2026-12-23).** Noted, not looked
  into yet. To find out first: which removal (a node on its page, a PC’s own adapter given back, or a
  server and its nodes), what was connected or paired at the time, and what the window showed that was
  confusing.
  *What was done (2026-12-23):* a node's page now has **Remove node…** for online and offline nodes,
  from any server's window; the confirmation names the devices that disconnect, says their pairings
  are kept and that the node has to be plugged in by USB once to be used again; a node on USB is
  refused until unplugged; a PC's own adapter keeps Stop using / Give back. The node is then gone
  from every server (docs/clustering.md, "Removing a node"). Also fixed: a node removed while its
  session ran came back as an offline entry while its input still arrived; its next PONG now puts
  its entry right.

- **Per-node "disable" toggle (2026-12-16, done).** Turns off Bluetooth connections through a
  node (node firmware 0.9.2+, `protocol/tunnel.md` §10). How it works:
  - The wish is kept per node serial in the settings (`[nodes.<serial>] bluetooth = false`,
    written only when off). `POST /api/v1/nodes/<serial>/bluetooth` with `{"enabled": bool}`
    (same host, origin and token checks as every API call) stores it and, if the node is
    connected by USB or Wi-Fi on 0.9.2+, sends `BLUETOOTH_SET` at once (`applies: "now"`);
    otherwise it's applied when the node connects (`applies: "conn"`). Turning a node off is
    refused (409) when its firmware is known to be older.
  - The node sends `BLUETOOTH_STATE` after every `HELLO`; when it disagrees with the wish the
    service sends `BLUETOOTH_SET` once per disagreement (again after a reconnect, never in a
    loop). Older nodes never send it and are never sent to; an `ERROR` for 0x7D marks a node
    unsupported.
  - Soloing: `POST /api/v1/nodes/<serial>/solo` with `{"on": bool}`. The settings' `solo` names the
    one node whose Bluetooth is on while every other node's is off, over their own wishes, which
    stay as they are: ending it (`on: false`, or setting any node's Bluetooth) brings them back,
    also after soloing one node and then another. Shared with every server; one before this
    version doesn't follow it. Each node has `solo` and `bluetooth_set` (its own wish).
  - State: each node has `bluetooth: {enabled, wanted, supported}`; `enabled` is the node's last
    `BLUETOOTH_STATE` (`null` unknown or unsupported), `supported` `null` until its firmware is
    known. `features.node_bluetooth` is true.
  - Window: node cards are buttons, so the On/Off switch is in the selected node's settings
    panel (a "Bluetooth" box above Firmware and Wi-Fi); the card shows a "Bluetooth off" badge
    and is dimmed. "Waiting for the node…" while the wish and the node differ; "Needs node
    firmware 0.9.2 — update it from Nodes → Set up and update" for older nodes. Devices connected
    through a node switched off disconnect (the node drops them). Demo mode supports it.
- **Several Blueteeth computers (2026-12-16, done).** Built as designed in `docs/multi-computer.md`
  (its "As built" section lists the changes; wire format `protocol/tunnel.md` §19): the joined
  PC shows a join code (Network → "Let another Blueteeth computer use this PC"), main adds it
  (Network → Servers → Add a server), then connects to it as a node and plays the devices routed there.
  Devices → "Plays on" picks the computer per device, Network sets the default and what happens
  when a computer is away; Home shows where each device plays. The questions it answered:
  - How a second instance finds and joins: pairing between services, and trust (each node's
    key is per service today, `protocol/tunnel.md` §8).
  - Who owns a node's link: one service talks to the node and forwards devices to the
    others, or the node talks to several services.
  - Routing per device, chosen in the window, remembered, with a default computer.
  - What happens when the chosen computer is off or asleep (fall back, or wait).
- **Flash a new board from Nodes → Set up and update (2026-12-16, done).** The owner's flow for adding a
  node: hold BOOTSEL, plug the board into the PC by USB, open Nodes → Set up and update, press **Flash
  Blueteeth**; Blueteeth installs everything and the node appears. Also how an older node moves to OTA
  (put it in BOOTSEL and flash it the same way). How it works (`service/src/web/boards.rs`):
  - No picotool and no driver: the service uses the board's own USB drive. Every 1.5 s it looks
    on `C:` to `Z:` for `INFO_UF2.TXT`; text naming `RP2350` is a board to flash, `RPI-RP2` or
    `RP2040` (a Pico 1) is listed as not supported. A drive slower than 0.5 s to answer (a
    sleeping network share) is skipped for a minute.
  - State: `boot_boards: [{drive, board, state, error, serial, version}]`, `state` one of
    `ready`, `unsupported`, `flashing_table`, `flashing_firmware`, `waiting_for_node`, `done`,
    `failed`; `features.flashing` is true. `POST /api/v1/boards/<drive>/flash` (same host,
    origin and token checks as every API call) starts it; 409 with a plain reason if a flash is
    running, the board is gone or an RP2040, or the firmware or table is missing or not valid.
    Nothing is written before that.
  - Before writing, `blueteeth_m4.uf2` must parse as a Blueteeth image (`firmware.rs`) and
    `blueteeth_pt.uf2` beside it (same folder as `advanced.firmware_file` or its default) must be
    a partition table (whole UF2 blocks, family `absolute`, first flash sector only).
  - The flash: copy `blueteeth_pt.uf2` onto the drive (create, write, flush, sync); wait up to 15 s
    for the board to restart (drive gone, or back without the file); wait up to 20 s for it to
    come back in boot mode (same drive letter, else the only new RP2350 drive); then copy
    `blueteeth_m4.uf2`, wait for the restart, and wait up to 45 s for a node to say `HELLO`. If the
    board doesn't restart after the table, the firmware isn't written. If it turns up in boot
    mode again instead of as a node, it didn't hear from the service in its trial window.
  - The Firmware page's step 3 shows the board found (drive and chip), the button, then the
    steps partition table → firmware → waiting for the node → done (with the node's name), or
    the error in plain words. The by-hand guide stays as a fallback (now: table first, then
    firmware). Demo mode shows a board appearing after 4 s and a simulated flash.
- **Pairings file, diagnostics and reset (2026-12-16, done).** Service `web/tools.rs` (routes,
  file names), `web/backup.rs`, `web/diagnostics.rs`, `web/reset.rs`; page
  `web/tools.js`. Every endpoint has the same host, origin and token checks as the rest of the
  API. Changed 2026-12-25: the service runs as a system account, whose Documents folder isn't
  the owner's. Diagnostics are now a download in the browser (nothing is written). A pairings
  file holds the Bluetooth keys, and on some PCs every local user can ask for one, so it stays
  on the PC: in `exports` in the service's data folder, which only an administrator can open,
  named with the UTC date, never over another file (` (2)`, ` (3)`, … added).
  - **Export pairings** (Devices → Pair): the page asks for a passphrase twice (8+
    characters) and shows the file name; `POST /api/v1/pairings/export {passphrase}` →
    `{path, count, identity}` (409 when there's nothing to export). The service writes
    `Blueteeth pairings YYYY-MM-DD.blueteeth`: `RoambaPF` (the old name, kept: docs/rename.md), version 1, u32 PBKDF2 iterations (600 000
    written, at most 10 000 000 read), 16-byte salt, 12-byte nonce, then ChaCha20-Poly1305 of the
    payload with the 41 header bytes as associated data. Key: PBKDF2-HMAC-SHA256 of the
    passphrase's UTF-8 bytes. Payload: `RMP1`, u16 count of (u16-length bond record exactly as
    `bonds.bin` keeps it, u8-length name), then 1 + the 38 shared identity bytes or 0. Which
    nodes held each bond isn't kept.
  - **Import pairings**: the page picks a `.blueteeth` file and sends it with the passphrase,
    `POST /api/v1/pairings/import {passphrase, file_base64}` (file at most 1 MB) →
    `{added, replaced, unchanged, identity: "adopted"|"kept"|"none"}`. Wrong passphrase, a
    damaged, cut or changed file: 400 "Wrong passphrase, or not a Blueteeth pairings file". Each
    bond goes into the master copy (a different record for the same address is replaced: a file
    has no dates, so the file wins and the answer counts it; a forget still being sent is
    dropped) and is pushed to every connected node; the others get it at their next sync. The
    identity is taken only if the service has none yet (then pushed as usual to nodes with no
    bonds of their own); otherwise "Kept this PC's shared identity", so nodes never switch
    identity silently.
  - **Diagnostics** (Settings → Advanced and the Log page): `POST /api/v1/diagnostics` →
    `{path}`, `Blueteeth diagnostics YYYY-MM-DD HHMM.txt`: version, system, uptime; each node
    (serial, firmware, link, Wi-Fi state and network name, round trip, Bluetooth on/off and the
    wish, node settings, identity address); each device (address, name, IDs, family, node,
    presentation, report rate, latency); `config.toml` (any setting whose name looks secret is
    replaced by "(removed)"; there are none); the kept log lines (the service keeps 500, the file
    takes up to 2000); and the whole state as the window sees it. The window adds the daily log
    files, the newest 4 MiB (`GET /api/v1/logs`, `/logs/<date>?from=<byte>` in 256 KiB parts).
    **Any server's, from any server's window (after 0.9.1):** the Log page picks whose log it
    shows (**All servers**: every server's lines as one log, by time, each with its server; the
    times are each server's own clock), and saves that server's file or every server's in one; `server=<id>` on `/log`,
    `/logs` and `/diagnostics` asks that server over the cluster link, servers only. An offline
    server, or one on 0.9.1 or older, is named as not included.
    **Software nodes' own logs (after 1.0.0):** the same picker lists each software node of every
    server, and shows what its program writes (`adapter-<key>-node.log`), which has Bluetooth's
    status codes and no times; the saved file has the newest 2 MiB of each. `GET /api/v1/logs/nodes`
    lists them, `/logs/nodes/<adapter key>?from=<byte>` reads one in 256 KiB parts (`old=1`: the one
    set aside before it), with `server=<id>` as above. Admins only, like the rest of the log. Built only from what the window
    is shown, so no Bluetooth or node keys, no Wi-Fi password, no window token. Both buttons
    show "Saved to …".
  - **Reset settings to defaults** (Settings → Advanced, confirm "Reset all settings to
    defaults? Pairings, Wi-Fi setups and node keys are kept. Room names, player slots and device
    settings go back to defaults." Reset settings / Keep): `POST /api/v1/settings/reset` →
    `{settings, restart: [{setting, label, from, to}]}`. `config.toml` becomes the defaults:
    global settings, every device's settings, each node's room name, signal correction and the
    Bluetooth switch wish (back to on; a node switched off stays off until it next connects,
    when the service asks it to turn on). Untouched: the secrets folder (node keys, `bonds.bin`,
    `identity.bin`), `device-names.toml`, and the nodes' own stored settings. Changed room
    settings go to the nodes as any settings change does. The page reloads the settings and
    lists the ports that need a service restart.
  - Demo mode fakes all four (an import passphrase containing "wrong" is refused).
- **Copy the shared identity automatically (2026-12-16, done).** Firmware 0.10.1
  (`protocol/tunnel.md` §15) with the service's `tunnel/identity.rs` and `web/identity.rs`:
  - The service keeps the shared identity (address, IR, ER) in `identity.bin` in the secrets
    folder, beside `bonds.bin`, written the same way; keys are never logged, shown or sent
    anywhere but to a node. With none stored, it asks (`IDENTITY_GET`) the node whose active
    address the most connected nodes share, then one that imported an identity or has bonds;
    a fresh board on its own is taken only after 10 s, in case a better node connects. Nodes
    A and B today both report 28:CD:C1:00:00:A1, so that is the one kept.
  - A node reporting another active address with no bonds gets `IDENTITY_PUSH` by itself
    (once per session; the node restarts its Bluetooth), then bond sync copies every pairing.
    A node with bonds of its own is left alone: its Nodes page shows "Own address: it doesn't
    use the shared Bluetooth address, so devices paired on other nodes can't connect to it." and
    **Use the shared address** (confirm: "Devices paired only on this node will need pairing again."),
    `POST /api/v1/nodes/<serial>/identity` (409 if not connected, never reported, already
    shared, or the service has none). `IDENTITY_PUSHED` 3 (busy pairing) is pushed again after
    that node's `PAIR_RESULT`; 1 shows "takes it when its Bluetooth is switched on".
  - State: `shared_identity` (address or null), each node's `identity: {address, factory,
    shared (null while the service has none), own_address (on another one for 15 s: logged as a
    warning, and Home shows a notice), imported, keys_ready, own_bonds, pushing, push:
    {status: applied|stored|refused|busy, text}}`, null for nodes before 0.10.1;
    `features.identity`. The Nodes page shows the address on the card ("Own address" when it isn't the shared one) and a
    "Bluetooth address" box; Nodes → Set up and update's step 5 is now "It joins automatically".
- **Small setup and status page on each node (2026-12-16). Built in firmware 0.11.15**, not
  yet tried on hardware (`src/node_page.c`, `src/web_text.c`, `src/setup_net.c`). Not the full
  window (its data lives in the service), but a page the node serves itself:
  - **Status page, read-only.** `http://<node's Wi-Fi address>/` (port 80, lwIP's raw TCP API:
    smaller than the SDK's httpd, which needs a generated file system). Shows the room (key
    `0x0D`, sent by the service; until then "Blueteeth node <last 4 of the serial>"), firmware,
    how long it has run, whether Wi-Fi is connected and its signal, the link to the Blueteeth computer
    ("USB", "Wi-Fi", or "Offline: not linked yet…" / "Offline: can't reach the Blueteeth
    computer"), Bluetooth On/Off, and the devices connected there: a number, "Bluetooth LE" or
    "Classic Bluetooth", signal. It has no sign-in, so after firmware 0.15.0 it names neither the
    Wi-Fi network nor the devices (the window does). No addresses, keys or passwords; no forms, no settings; no
    script; a meta refresh every 30 s and nothing live. At most 2 connections, one request
    each, closed once answered, after 5 s without a whole request, or 10 s unacknowledged.
    Headers: `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline';
    form-action 'self'; frame-ancestors 'none'`, `no-store`, `nosniff`, `no-referrer`. Node
    setting `0x0C` (default on) turns it off, which closes the port (`protocol/tunnel.md`
    §13). The service sends both (built 2026-12-16, §5.5): the Nodes page's **Status page**
    switch and each node's room name.
  - **First-time Wi-Fi setup without a computer.** Hold BOOTSEL 5 s (a short press still pairs,
    2 s still cancels) when no network is stored, or the stored one hasn't been joined for
    3 minutes (otherwise the console says why not; console `wifi setup` skips that rule, for
    testing). The node stops joining, scans, then opens the access point
    **Blueteeth-setup-<last 4 of the serial>** for 10 minutes: WPA2 with the node's own
    password (below; open up to firmware 0.15.0), its own DHCP (one lease,
    192.168.4.2, to the first client only) and a DNS that answers every name with the node,
    so a phone shows the page as a sign-in page (or open `http://192.168.4.1/`). The light
    blinks fast meanwhile. The page lists the networks found (strongest first) and takes a
    typed name and the password; Join stores it like `WIFI_SETUP` (`wifi_set`), shows "Saved
    … Plug the node into the Blueteeth computer by USB once to link it", closes the access
    point 1.5 s later and joins. The node still needs its service key from a USB setup
    (`NET_SETUP`) before it can reach the service; the page says so.
  - **Protections.** The form carries a 128-bit random token made when the access point opens
    (`get_rand_128`), compared in constant time; a POST is taken only from the access
    point's own address and subnet (local 192.168.4.1, remote 192.168.4.0/24) while it's
    open, so nothing on the home network can post at all. The password is never shown,
    printed or logged; the request buffer, the page buffer and the password are wiped after
    use. Names from the air (devices, networks) and the room name are HTML-escaped.
  - **The network's password** (after firmware 0.15.0). The node makes it at random the first time it
    is needed (12 letters and digits, about 59 bits) and keeps it in flash. It isn't made from the
    serial, which is in the network's name. Whoever sets the node up can see it on the node's page in
    the window (**Set up from a phone instead**, administrators only, also while the node is offline)
    and on its serial console (`page`, or when the network opens). The service learns it when the node
    connects (`SETUP_NETWORK`, `protocol/tunnel.md` §8). A node updated over the air tells it when it is
    back. A node no server has met since the update can't be set up from a phone until it has been
    plugged in, and setting it up by USB always works. WPA2 doesn't hide the traffic from somebody who
    has this password and saw the phone join.
  - **Threat model up to firmware 0.15.0** (someone within Wi-Fi range during the 10 minutes after the
    owner held the button). The access point is open, so they can: (1) join first and take the one DHCP
    lease (the owner then can't get an address: hold the button again later); (2) read the
    setup page: the networks the node sees (public anyway) and the token; (3) submit their
    own network, so the node joins it: it still can't reach the service without the key
    given over USB, and the Wi-Fi tunnel is authenticated and encrypted with that key, so
    the worst is a node that's offline until the owner sets it up again; (4) passively
    capture the home Wi-Fi password as the phone sends it (plain HTTP on an open network).
    (4) is the real cost. Proportionate because it needs physical access to start (the
    button), someone listening in that window, and it closes as soon as the password is
    sent. With the password above, all four need the password first. Setting up Wi-Fi from
    the window over USB stays the recommended way. CSRF from another site is covered by the
    token (and the phone has no other network meanwhile).
  - **Cost** (0.11.15 against 0.11.14, with the reset report): flash +24.3 KB (the pages and
    their text ~11 KB, the server, DHCP/DNS and the reset report), RAM +12.3 KB (two 2 KB
    request buffers, a 6 KB page buffer, the device list, lwIP pools: 8 TCP and 6 UDP pcbs);
    232 KB of 512 KB used before the heap. The page is sent from its buffer without a copy,
    so lwIP's heap (shared with the Wi-Fi tunnel) isn't used for it; a second connection
    waits (≤1 s) until the first is acknowledged. Pages: status ~2.5 KB, setup ~2.2 KB plus ~130 bytes a network; with
    names that are all escapes it shows fewer networks until it fits.
  - Host tests: `firmware/tests/test_web_text.c` (escaping, request and form parsing, token,
    password rules, that both pages escape what they show and fit).
- **Start + Select shows as the Xbox button on the test page (2026-12-16),** but Windows
  doesn't see a Guide press. Capture the controller's raw input to tell a controller quirk
  from a conversion bug.
- **MQTT control, with Home Assistant discovery (2026-12-16) — built 2026-12-16.** `service/src/mqtt/`,
  `rumqttc` 0.25 (owner-approved) over the service's own rustls (`aws-lc-rs`). Settings →
  **Home Assistant**: on/off, broker address and port, TLS (system certificates or a CA file),
  user name, password (secrets folder only, kept for that broker; the window only says whether
  one is set), base topic `blueteeth`, discovery prefix `homeassistant`, with the connection state and
  last error. Publishes `<base>/status` (last will), this computer, each node (status with
  "Offline: <reason>", room, firmware, link, devices, Bluetooth) and each device (connected or
  asleep, room, signal rate-limited to 3 dB / 5 s, battery, player, plays on); commands for node
  Bluetooth, restart, identify and pairing, device reconnect, reconnect Bluetooth and forget, through
  the window's own code paths. Devices appear by a keyed hash of their address, never the address.
  See docs/mqtt.md.
- **Bluetooth off on the light (2026-12-16, firmware done).** On nodes with a single-colour
  light, Bluetooth switched off shows three flashes every 2 s; in Quiet, three short blips every
  4 s. Off still means off. Pico firmware `m1_main.c`. RGB nodes: not decided yet.
- **RGB and dimmable lights on every board (2026-12-16; Pico built 2026-12-17, firmware 0.13.0, not tried
  on hardware; ESP32 tabled).** Nodes page → node settings → "Light fitted": Board's own · One LED ·
  Red, green, blue · WS2812 / SK6812, with the pins (and lit-when-low or colour order), "Use this
  light", and Brightness 5–100 % for a fitted light (protocol/tunnel.md §13 keys `0x0F`, `0x10`).
  Board's own stays the plain blinks. Was: support an RGB LED
  (WS2812/SK6812 or separate red/green/blue pins) and a single-colour LED that can be dimmed (PWM)
  on all boards, Pico and ESP32: the RGB status scheme of the ATOM U (blue pulse standing by,
  blue flash pairing, steady connected; since 2026-12-29 the colour is the node's mode, blue for a
  computer's and purple for a console's, and the movement its state) wherever an RGB LED is fitted, pulsing and dimming on a
  PWM pin, and the plain on/off blinks where only the Pico W's radio-chip LED exists. Needs a
  per-board light description (pin, kind, colour order) and the Nodes page's light settings to
  match.
- **Home links to the right screen (2026-12-16, built 2026-12-17).** Clicking a node on the Home page
  opens the Nodes page with that node selected; clicking a device opens the Devices page with that
  device selected.
- **A joined computer shows offline while it plays devices (owner, 2026-12-16, bug, fixed
  2026-12-17: Home's Servers panel shows each server's link state, not the node entry).** On the main computer's Home page a joined computer's room said "Blueteeth computer
  · offline" with a dashed light, while a mouse routed to it ("Plays on" that computer) was
  working there. The computer's state on Home doesn't follow the link that carries the devices.
  Check what sets a computer's online state (`service/cluster/src/computers/`, the link to it as a node)
  against what Devices and routing use.
- **Blueteeth server and Blueteeth client (owner, 2026-12-16 and 2026-12-17; built
  2026-12-17).** One program and one installer, with a "Server or client" choice (the owner was
  told the defaults: one installer, a client takes a key slot, Wi-Fi nodes fail over to a
  client). A server is what was built before; a client plays the devices sent to it and runs
  its nodes in full, and manages nothing: its window shows Home, Devices, Test, Signal,
  Network, Log and Guide, with only joining and leaving. How: `docs/clustering.md`, Clients.
- **Servers apart from Rooms on Home (owner, 2026-12-17, built 2026-12-17).** Rooms lists only
  nodes; a Servers panel under it lists every server in the cluster (this PC first), each with
  its state and the devices it sends to this PC.
- **Cluster first on the Network page (owner, 2026-12-17, built 2026-12-17).** The cluster
  section (servers, key slots, join and remove) is at the top of the Network page; the node map
  says "How each node reaches its server", each node drawn from the server holding it. The
  Servers table keeps each row on one line, columns as wide as their contents, the actions
  right-aligned (owner's look, 2026-12-17).
- **Which server a device connects through (owner, 2026-12-17, built 2026-12-17):** "Connected in
  <room> through <server>" in a cluster. On the Devices
  page, each device says which server in the cluster it connects through (with the node), for this
  server's devices too, not only other servers' ("held by"). With the cluster-first Network page.
- **Tray: start, stop and restart the service (owner, 2026-12-17, built 2026-12-17).** A "Service"
  submenu in the tray, shown only when the Windows service is installed: "Start the service"
  (enabled when it doesn't answer), "Stop the service" and "Restart the service" (enabled when it
  answers). They run `sc.exe start/stop Blueteeth` and wait up to 30 s.
- **The service starts at boot, as the system (owner, 2026-12-16, built 2026-12-17 on Windows).**
  Built: a Windows service named "Blueteeth" (LocalSystem, automatic start, restarted on failure),
  with the window token in `%ProgramData%\Blueteeth Window\` readable by any signed-in user (full control only for administrators,
  docs/packaging.md), the signing key in `%ProgramData%\Blueteeth\signing`, and a per-machine installer (docs/packaging.md).
  The system unit on Linux is still to do. The text below is the original brief: the host service
  only ran once someone signed in, so nodes and devices waited for a sign-in. It
  should run as a system service that starts at boot: a Windows service (LocalSystem) instead of
  the sign-in start, and a system unit on Linux instead of the per-user one. To settle when it's
  built: where the window token and data folders live (today per user, `%LOCALAPPDATA%`), how the
  tray finds and authenticates to a system service, usbip-win2 attach without a signed-in user,
  the installer and packages (install, upgrade from the per-user start, uninstall), and whether
  it needs a new crate for the Windows service (needs the owner's OK).
- **A small version number at the bottom of the nav bar (owner, 2026-12-17; done 2026-12-17).** The
  next time the window's web UI changes, add the service's version, small and subtle (muted,
  small type), at the bottom of the nav bar, so it's easy to see which build is running.
- **No "node offline" pop-ups during a node's update (owner, 2026-12-17; done 2026-12-17 in the tray: no "went away" or device "disconnected" toast while the node's update is running).** A node
  drops off while it restarts into new firmware, and the window shows it as offline in a pop-up.
  While an update is running for that node (sending through confirming), its expected restart
  shouldn't raise an offline pop-up; the update's own progress already says what's happening.
  Only an update that fails, or a node that stays away past the update's restart timeout, should.
- **Look into the ESP32 node's Wi-Fi dropouts (owner, 2026-12-17, not started).** The ATOM U on
  0.11.40 lost its Wi-Fi link every 20 to 30 s for a while: both ends logged "nothing from the
  other for 5 s" at the same moments, and the node counted about 2,700 link failures starting
  some 4 hours after boot. A power cycle cleared it for a while. Find whether it's the node's
  Wi-Fi (power save, memory, the TCP stack stalling), the network, or the 5 s silence limit being
  too tight while it's busy (Bluetooth and an update at once).
- **The controller Test page with a device playing on another server (owner, 2026-12-17; built
  2026-12-24).** It lists Blueteeth's connected controllers, wherever they play. One this browser sees
  itself is shown as the browser has it, as games do; any other as the server it plays on reads it
  (`GET /api/v1/devices/<address>/diagnose`, passed on to that server, up to 60 times a second for one
  on this PC and 30 for another's). Two controllers of one type are the same to a browser: the page
  tells them apart by what is pressed, and until then shows the service's reading (2026-12-25). With
  each: its node and link, Bluetooth type, where it plays, signal, battery and reports. Phones and
  tablets have it too. A device passed through unchanged has no picture there: nothing decodes it.
  A device that plays on another PC says so, and **Borrow for this test** has it play here until the
  page is left, hidden or closed (owner, 2026-12-25; `service/src/web/plays.rs`: the service gives it
  back 10 s after it last heard from the page, and when it stops; not after a crash or a power cut).
