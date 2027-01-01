# Playing on a Nintendo Switch over USB: plan

Status: step 1, the controller emulation on a Pimoroni, works: all four joined on the owner's Switch 2
(2026-12-29, [docs/tests/console-usb.md](tests/console-usb.md)). Steps 2 and 3 are built (firmware 0.17.0) and pass
their tests on the PC, and **one controller played on the owner's Switch 2 through the server** (2026-12-29): typically
18 ms from its node to the console. The console didn't see the node after the setting restarted it, until it was
plugged in again: from firmware 0.17.2 the setting waits for the next start instead. Step 4 is built and partly tested (§4), and step 5, the window, is done: the owner set the console up from it alone.
6 to 8 are action items for afterwards.

What step 1's test settled: unused slots can stay plugged in, as the Switch doesn't show them; the player lights
tell which slots have a player; and USB must be up before Wi-Fi, since the node most likely restarts each time the
Switch sleeps or wakes.

## 1. Goal

A node plugged into a Switch is up to four wired Pro Controllers. Any controller Blueteeth knows,
connected through any node, can play there: the Switch is one more choice under **Plays on**.

**Done when** two controllers of different makes play a game on the owner's Switch through one node for an
evening, with rumble, and moving one to a PC and back works from the window and with a quick switch.

**USB only** (owner, 2026-12-29). Bluetooth to the Switch (`docs/bt-passthrough.md`) is set aside: the Switch
tells controllers apart by Bluetooth address and a node's radio has one, so it would take a node per player.

**Not in this plan:** PS5 and Xbox (they ask a controller to prove itself), keyboards and mice on the Switch,
NFC, audio, the Switch 2's own controller protocol (C, GL and GR buttons, mouse), waking the console, and
other USB hosts such as a TV box. The last is a later addition to the same design.

## 2. What is known, and what isn't

| | Source |
|---|---|
| A Pico can be four Pro Controllers on one USB device: four HID interfaces, `057E:2009`, each polled every 8 ms | [switch-pico](https://github.com/jyapayne/switch-pico) (MIT): its README and descriptors, read 2026-12-29. Not tried here |
| The Switch needs **System Settings → Controllers and Sensors → Pro Controller Wired Communication** on | Same README |
| A Switch 2 can cut USB power for a moment when it goes to sleep or wakes, which restarts the node | Same README, "hardware testing" |
| The service already answers the wired Pro Controller's handshake and commands, for a PC | `service/devices/src/profile/switch/pro.rs` |
| Wi-Fi from a Pico node to the PC: about 8 ms typically, up to 0.7–2 gaps over 40 ms a second, worst 98–168 ms | `docs/wifi-latency.md` §1, §3, §5 |

**Open, and settled by step 1:** whether the owner's Switch takes all four, whether an unused one shows up
as a player, and what the Switch asks that a PC doesn't.

## 3. How it works

```text
controller → any node → server → Wi-Fi → node on the Switch → USB → Switch
             (Bluetooth)          ←  rumble, player lights  ←
```

The server the console's node is linked to does the converting. A controller on another server's node goes
there the way it goes to another PC today, then on to the console.

**The node answers the Switch by itself.** The handshake, device info, calibration reads and "OK" replies come
from the node, not the server: they are the same every time, and a Wi-Fi gap must not make the Switch drop
a controller. The server sends only what the controls are doing.

**Fixed calibration.** The node reports one ideal stick and motion calibration for every slot. The server
scales each controller to it, as it already does for a sideways Joy-Con.

### 3.1 The node

- **A setting for the USB port:** *Computer* (as today) or *Console*. New key `0x12` in `NODE_SETTINGS`, kept in
  flash, applied by a restart. `NODE_BOARD` features bit 1 says a node can do it.
- **As a console's node it shows only the Pro Controllers on USB.** The tunnel, serial console and picotool
  reset interfaces are gone, so it talks to the server over Wi-Fi only. Firmware updates still work that
  way. Its printed log would be lost: a Pico node sends none over Wi-Fi today, so step 2 adds the few lines that
  matter (`LOG`, which ESP32 nodes already send over their serial link).
- **It goes on being a node:** controllers can connect to it too.
- **Four slots.** Each keeps the last state it was given and repeats it whenever the Switch asks.
- **Nothing sticks.** A slot with no word from the server for 500 ms lets go of everything and stops its
  rumble. The server repeats an active slot's state every 100 ms, so 500 ms means the link is lost, and is
  well past the worst gap measured (168 ms).
- **Start-up:** the setting has to be read before USB starts, and today flash storage opens after it
  (`m1_main.c`). In console mode, USB starts later, and the 3 s wait for a terminal is skipped.

**Getting back to normal.** This matters most, since a node in console mode can't be reached by USB:

1. The window, over Wi-Fi.
2. BOOTSEL held for 10 s, which also makes a computer's node a console's. The light goes out, confirms
   it with three quick flashes for a computer or five for a console, and goes out again. Today 2 s cancels pairing and 5 s asks for Wi-Fi setup; both stay.
3. BOOTSEL held while plugging it in, then the USB drive, as ever.

The node refuses the change to *Console* unless it is on Wi-Fi at that moment; it may be on a computer's USB port too.
It becomes a console's at its next start (firmware 0.17.2), so it is chosen first and plugged into the console after.

**Boards:** the Pimoroni Pico Plus 2 W, and the Pico 2 W untested. Not the Pico W at first: it has little memory
left and takes no updates over Wi-Fi. Not the ATOM U: its USB port is a serial chip and can't be a controller.
Not a PC's adapter.

### 3.2 Between server and node

New messages in `protocol/tunnel.md`, in the free range `0xB0`–`0xB3`:

| Type | Direction | What |
|---|---|---|
| `CONSOLE_INPUT` | server → node | Per slot: in use or not, buttons, sticks, battery, motion |
| `CONSOLE_INPUT_ACK` | node → server | How far it has taken them |
| `CONSOLE_OUTPUT` | node → server | Per slot: rumble, player lights |
| `CONSOLE_STATUS` | node → server | Whether the Switch is there, and which slots it uses |

- **All four slots go in one packet**, so four controllers don't mean four times the packets.
- **By UDP, as input comes today** (§22), so one lost packet doesn't hold up the rest. That road runs only
  from node to server now; this adds the other direction, with keys of its own from the same session.
- **Sticks: only the latest counts. Buttons: no press may be lost.** After a Wi-Fi gap, a press and its
  release can arrive together. Button changes are numbered and repeated until the node confirms them, and
  the node shows each one to the Switch for at least one report.
- Rumble goes back on the ordinary link, unpacked by the node so that the latest is enough, and is said again
  while it lasts, so it stops by itself.

### 3.3 The server

- **Where a device plays:** the `computer` setting also takes `node:<serial>`. It resolves to the server that has
  that node now, and that server presents the device on the console instead of plugging it in.
- **Slots:** first free, 1 to 4. A Joy-Con pair takes one. A fifth controller waits, and the window says why.
  The Switch decides player numbers; its lights come back and set the controller's, as a PC's do today.
- **Converting:**

  | Controller | How |
  |---|---|
  | Switch, Joy-Con (single or pair) | The state `pro.rs` already builds, scaled to the fixed calibration |
  | Xbox, PlayStation, Steam, Wii U, generic | The common Xbox-style state (`Converter::controls`) to Switch buttons and sticks; triggers press ZL and ZR from half way |

- **Face buttons** (owner, 2026-12-29) follow Blueteeth's settings. Today's `nintendo_layout` (by label or by
  position, for every controller) covers Nintendo controllers shown as Xbox ones. A second option beside it
  covers the other way round, **other controllers on a Nintendo console**:

  | | Xbox A, PlayStation Cross (bottom) | Xbox B, PlayStation Circle (right) |
  |---|---|---|
  | By label | A | B |
  | By position | B | A |

  X and Y (Square and Triangle) go the same way. It starts out as `nintendo_layout` is set, until it's changed.
  Nintendo controllers on the console are always as they are. A device's button profile applies as on a PC.
- **When the console's node is away,** `computers.when_away` decides, as for a server.
- **Rumble** to a Switch controller goes on as it is. For the others, the Switch's rumble becomes two motor
  speeds: a new conversion, the reverse of `rumble::frame`.
- **Quick switches, automations, button profiles and Home Assistant** go by the same setting, so the console can
  be a stop in them. A device that leaves lets go of everything on the console first.
- **Older servers** don't know `node:<serial>` and would play the device themselves. The window offers a
  console only when every server and client is new enough.

### 3.4 The window

- **Nodes:** "USB port: Computer / Console", with a warning about losing USB access and how to get back.
- **Plays on:** the console, by its node's name, beside the PCs.
- **Home:** the console in its room, with who plays there and whether the Switch is on.
- **Guide:** the Switch's own setting, and which port to use.

Names and wording are settled with the owner before they're built.

## 4. Steps

Each ends with a commit. Step 1's four controllers joined (2026-12-29); the rest are action items.

| | Step | Passes when |
|---|---|---|
| 1 | **Test firmware**, on its own: four Pro Controllers, no Wi-Fi, no server (§5) | The Switch takes them (§5) |
| 2 | **Console mode in the node firmware:** the USB setting, handshake, slots, log lines, the three ways back | Tests for the handshake and the slots; the node changes over and back on real hardware |
| 3 | **Messages and the server's side:** input, one controller to one slot | An Xbox controller plays on the Switch |
| 4 | **Everything else a player needs:** four slots, every family, Joy-Con pairs, rumble, lights, moving between PC and console | Two makes of controller at once, moved there and back |
| 5 | **Window, Guide, docs** | The owner sets it up from the window alone |
| 6 | **Motion** for controllers that have it | Gyro aiming feels right in a game |
| 7 | **Only if the delay is felt:** controllers connected to the console's own node skip the server | Measured before and after |
| 8 | **Console presets** (§4.1), after step 5 | A preset is changed, copied and put back from the window |

**Step 4 is built** (firmware 0.18.0). On the owner's Switch 2 (2026-12-29) an Xbox controller joined, took a screenshot with Share, rumbled in a
game, and was moved to a PC and back from the service. **Not tried there yet:** two controllers at once, a Nintendo or
PlayStation controller, a Joy-Con pair, and the player lights. How it came out:

- **Slots:** the first free one. A Joy-Con pair is one player. A controller that drops out keeps its slot for the
  grace period; one that is moved gives it up at once. A fifth waits, and the window says so.
- **A stop can't get lost** (firmware 0.21.1): over Bluetooth LE a node could send a controller one report at a time and
  refused what came meanwhile, so a rumble's stop could be dropped and the controller went on (the owner's Switch 2,
  2026-12-30, in the order screen; the log says "refused our frame type 0x13"). Now it waits (`firmware/src/out_queue.h`).
- **Rumble** is unpacked at the node, not in the service: most of what a Switch sends builds on the packet before
  (`docs/research/controllers-nintendo.md` §2.7), so "latest only" would have gone wrong.
- **Lights:** a Nintendo controller shows the console's own pattern, an Xbox one its ring or nothing, a PlayStation
  one the player's colour.
- **Capture** is the Switch controllers' Capture and the Xbox Share button. PlayStation's Create stays Minus.
- **Face buttons:** the setting is the console preset's since §4.1.
- **The console's node away** for longer than the grace period: `computers.when_away` decides, so the controller
  plays on this PC or waits.
- **Quick switches** take `node:<serial>` among their computers. "Every PC" is still PCs only. **Home Assistant**
  lists the console under Plays on, by its node's name.

**Step 5 is done** (2026-12-29): the owner set the console up from the window alone. Quick switches to the console and a
fifth controller waiting were checked in the window's demo or by tests only. Names and wording are the owner's choice:

- **Nodes:** "USB port: PC / Console". Console can't be picked until the node is on Wi-Fi. Changing to PC asks first
  while somebody plays there.
- **The console goes by its node's name,** with "console" beside it, under Plays on (Home, Devices) and in quick switches.
- **Home:** the node's own row says whether the console is on, and how many play and wait. A controller dropped on it
  plays there; connecting through that node is in the controller's own choices.
- **Guide:** "Play on a console".
- **Not as §3.3 has it:** the window offers the console whatever version the other servers have. An older one does no
  harm there.

**Step 6 is built** (2026-12-29, firmware 0.19.0), not tried in a game yet:

- The server turns each controller's motion into an ideal Pro Controller's, by the controller's own calibration. The
  node puts it in all three samples of a report. An older node skips it.
- **Who has it:** Switch 1 and 2 controllers, DualShock 4, DualSense. Xbox controllers have no motion sensor. A Steam
  Controller's and a Wii Remote's isn't read.
- **Joy-Con used as one:** the right one's, as that is the hand games aim with. One held sideways is turned.
- **A gap:** a turn stops after 100 ms with nothing new, so aiming doesn't drift on.
- The Test page shows what the console is told. Of the Joy-Con 2, gravity and tipping
  the front down go the right way (measured on a right one, 2026-12-29); turning and the gyro's scale are still unconfirmed.

**From any server's node** (built 2026-12-29, not tried on hardware): a controller connected through one server plays on
a console whose node another server holds. Its own server passes its reports on, as to a PC there, and the console's
server plays it. The controller's server has to have this version too: until then the window says "update … first".
The state has `any_console` for a node whose server can, and `read_by`, the server that reads a device for a console
elsewhere.

**Not there yet:** automations can't send a controller to a console.

### 4.1 Console presets

Asked for by the owner (2026-12-29). A preset is what a console's node pretends to be. Blueteeth comes with one per
console; presets can be changed, added, and put back to their defaults. All servers of a cluster share them, and each
console's node picks one.

| Option (owner, 2026-12-29) | |
|---|---|
| **What the controllers show up as** | The main one: a kind from the table below. The node restarts when it changes |
| **How many controllers** | 1 to 4. The node restarts |
| **Grip colours** | One per controller, where the kind has them (Pro Controller). The node restarts |
| **Face buttons** | By label or by position, in place of `controllers.console_layout`. Works at once |

Left out by the owner: rumble strength, motion on or off, trigger point. Not offered: how long buttons stay held.

**Which consoles can work.** The owner wants the kind that suits each platform: Xbox, PlayStation, Switch, PC, and older
ones. Only what a console takes without its maker's security chip is possible:

| Console | Shows up as | |
|---|---|---|
| Switch 2, Switch | Wired Pro Controller | Built. Tried on a Switch 2 |
| PC, Steam Deck, Raspberry Pi | Xbox 360 controller | Built. Four on one node is **unconfirmed** |
| PlayStation 3 | DualShock 3 | Built, one per node: others do it on this chip. Not tried |
| Wii U | GameCube adapter, four controllers in one | Built, not tried. Only games that take the adapter: in practice Smash Bros. |
| Original Xbox, PlayStation Classic | Their own controllers | Built, one per node, not tried; the original Xbox needs an adapter cable |
| Xbox One, Series X and S | - | **No:** they check for a security chip |
| PlayStation 4 and 5 | - | **No:** the same. A PS5 takes PS4 controllers in PS4 games only, with the same check |
| Xbox 360 | - | **No:** the same. Others imitate the chip; Blueteeth doesn't |
| Wii | - | **No:** its games don't take USB controllers (**unconfirmed**) |

A converter made for the last group, between the node and the console, may take the Xbox 360 controller or the Pro Controller. It
brings its own chip and is usually for one player. **Unconfirmed**, and nothing of ours is needed for it.

Sources: GP2040-CE and OGX-Mini (what the same chip does elsewhere), read 2026-12-29.

**Built** (2026-12-29, node firmware 0.20.0). The owner chose to build every kind at once: only the PC's and the Switch 2's are to be
tried on hardware. The rest follow what other projects found, and the window says they haven't been tried on a console.
**Not tried on hardware yet: any of it**, the Switch 2 with this firmware included.

**Tried on a PC** (2026-12-29): with 0.20.0 Windows loaded its driver for the four Xbox 360 controllers but gave games
none of them: each one's class descriptor named the first controller's endpoints. Firmware 0.20.1 names its own, and all
four are there. From 0.20.2 each has a name of its own, "Blueteeth player 1" to 4 (its interface's), which Steam shows.
Playing through it is still to be tried.

- **Presets:** one per console in the table (`service/devices/src/console/presets.rs`). The settings hold only what was changed
  (`console_presets`), so putting one back is dropping that. An added one is made from a built-in one and is put back to that one's options.
  All servers of a cluster share them, and which node has which (`console_nodes`).
- **For one node only** (owner, 2026-12-30): a node can have changes of its own to its preset (`console_own`, by serial),
  made on its page with "Change for this node". The preset and its other nodes stay as they are. What the node didn't
  change follows the preset. "Back to the preset" drops the changes, and so does choosing another console. A server on
  0.9.7 doesn't know them: a node connected to it gets the plain preset.
- **To the node:** setting `0x13` (`protocol/tunnel.md` §13), sent when it differs from what the node lists. The node keeps it. A
  change of kind, number or colours restarts it. If the console doesn't see the controllers then, unplugging the node helps
  (**assumed**, from how step 1 went).
- **Face buttons** go by the preset at once. "As in Settings" follows `nintendo_layout`. `controllers.console_layout` is
  read from old files but not used any more.
- **One controller per node** for the DualShock 3, the first Xbox and the PlayStation Classic; four for the others.
- **Player lights and rumble** work for every kind that has them; the PlayStation Classic has neither.
- **In the window:** Devices → Console presets, and "Console" on the node's page, under USB port.

**Delay** is measured in step 3: from a report's arrival at its node to the console node's next USB report.
A first guess is 20–30 ms: Wi-Fi twice at about 8 ms, and up to 8 ms for the Switch to ask. If the typical
figure is over 40 ms, step 7 comes before step 4.

## 5. Step 1: the test

A separate image (`blueteeth_console_test`, built by name like `blueteeth_m0`), with the radio off. It goes on
a spare Pimoroni, and the node's normal firmware goes back on by the USB drive afterwards.

It presses nothing until BOOTSEL is pressed. Then, for one slot after another: L and R together (how a
controller joins), then the D-pad once each way: 10 seconds in all. No A or Home, so it can't start or buy
anything.

**What the owner does** ([steps](tests/console-usb.md)), about 5 minutes, on the Switch 2's Change Grip/Order screen:

1. Turn on Pro Controller Wired Communication, and plug the node into the Switch.
2. Before pressing anything: how many controllers does the Switch show?
3. Press BOOTSEL, and count the players that join.
4. Put the Switch to sleep and wake it: do they come back?

| Result | Then |
|---|---|
| Four join, unused ones don't show | As planned |
| Unused ones show as players | Leave a slot silent until a controller has it; if the Switch still shows it, make the number of players a setting |
| Only one joins | One player per node; the rest of the plan stands |
| None | Stop, and compare with switch-pico's firmware on the same board |

The test keeps the first few hundred commands the Switch sends in flash, to be read back on the PC, so step 2
answers what this Switch really asks.

## 6. Risks

| Risk | What we do |
|---|---|
| **Delay and gaps:** input crosses Wi-Fi twice, and a gap holds up all four players | One packet for all slots, UDP, step 7. A server on a network cable takes one crossing's trouble away |
| **The node's own Bluetooth** shares its antenna with Wi-Fi and makes gaps worse | Suggest turning Bluetooth off on the console's node when another node is near |
| **A node nobody can reach:** console mode with the Wi-Fi password changed | The three ways back (§3.1) |
| **Power cuts when a Switch 2 sleeps** | The node starts again with every slot let go and rejoins by itself; how long that takes is measured in step 2 |
| **Nintendo changes what it accepts** | Can't be prevented. The Guide says so |
| **Nintendo's USB ID on the board:** nothing else is accepted as a Pro Controller | Only in console mode, which is off by default. The service already uses the ID for its virtual controller on a PC |

Our own code is written from `pro.rs` and `docs/research/controllers-nintendo.md`. If anything is taken from
switch-pico, its MIT notice goes with it.

### Open: a Joy-Con 2 pair's sticks fought each other (2026-12-29)

Seen by the owner in the Switch's menus as well as in games, soon after the pair connected through another
server's node; buttons worked, and an Xbox controller on the same node played well. It stopped by itself. Cause not known.

- **Not motion**: the menus don't use it.
- **When recorded later** the sticks were clean at the server, each half giving the same sticks, and the Switch's
  own stick screen (Calibrate Control Sticks) looked normal. It isn't known whether they still fought at the time.
- **In a test** (`a_joycon_2_pair_holds_its_sticks_steady_on_a_console`) the halves never move each other's stick.
- **The log** has the pair connecting twice and being presented again twice in the 90 s around it, and no
  unanswered calibration read.

If it comes back: leave everything connected and look at the Switch's stick screen first, then at the Test page.
The Test page's two halves can differ for up to 0.1 s; that alone isn't the fault.

## 7. Decisions

| | |
|---|---|
| **Which console** | A Switch 2 (owner, 2026-12-29). Every test is on it; the first Switch should work and stays untested |
| **Face buttons** | By Blueteeth's settings, with an option for Nintendo consoles (owner, 2026-12-29; §3.3) |
| **When the console's node is away** | The existing setting for a server that's offline decides (owner, 2026-12-29) |
| **Share or Create button** | Xbox Share is Capture; PlayStation Create stays Minus, as it has no other |
