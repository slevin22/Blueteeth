# A PC's Bluetooth adapter as a node: prototype plan

Status: stage 1 approved by the owner 2026-12-17. Later stages start when the one before passes.

## 1. Goal

The host PC's spare Bluetooth adapter (Realtek RTL8761BU, USB `2C0A:8761`) works as one more
Blueteeth node, with no Pico or ESP32. Windows keeps its own Bluetooth on the other adapter.

**The prototype is done when** the PC node shows up beside the others, a controller paired
through a Pico node connects through it without pairing again, and it has lasted a few days of
normal use.

**Later goal, which shapes the design now (§3.1):** several adapters on one PC, far apart on
USB-over-Cat5 extenders, each one a node for its room.

**Not in the prototype:** running several adapters, installer, setup in the window, other
adapter models, Linux, updates from the window.

## 2. What the adapter tests showed

Source: `tools/adapter-test`. One adapter, one Xbox controller, one Classic controller.

| Check | Result |
|---|---|
| Start | about 0.1 s; about 0.35 s when the firmware is loaded |
| Stick reports at a 7.5 ms interval | 67 a second, longest gap 37 ms |
| Round trip | 15 ms |
| Rumble, Classic controller | work |
| Another Bluetooth address | works: firmware setting `0x0030`, after dropping the firmware |
| Reconnect by scan, then connect (as nodes do) | 4 of 9 |
| Reconnect with the white list, started before the button press | 7 of 7 |
| First try at pairing | failed in both full runs; the second try worked |

Not tested: both controllers sending at once, a real PC restart, and **the white list used after
the device has been heard**, which is what §4 needs.

## 3. Design

**A third platform for the same firmware.** The ESP32 node already compiles the shared sources
in `firmware/src` with its own small platform layer. The PC node does the same in
`firmware/pc/`, so pairing, device handling, room choosing and the tunnel are not written twice.

| Part | Pico / ESP32 | PC node |
|---|---|---|
| Radio | built in | BTstack's WinUSB transport and Realtek loader, from `tools/adapter-test` |
| Link to the service | USB, serial or Wi-Fi | standard input and output of the program |
| Storage (pairings, settings) | flash | a file in Blueteeth's private folder |
| Restart | chip reset | the program exits and the service starts it again |
| Light, button, Wi-Fi, updates | yes | left out |

**A separate program, started by the service.** Reasons:

- A crash in the Bluetooth code can't take the service down.
- The service stays free of BTstack, which has its own licence (§7).
- Pipes need no network port and no node key: only the service can talk to the program.

The service needs a small addition: start the program, read its output on a thread (a pipe has
no read timeout, and `LinkReader` needs one), restart it with a growing delay if it stops, and
add the board to its list. `link::from_streams` already accepts any byte stream.

**Language:** C, as the firmware. **Compiler:** the Visual Studio build tools already on the
desktop; clang-cl if the shared sources need it.

**Node serial:** made once from the adapter's own address and stored, so it stays the same after
the shared address is applied. It must not start with `RC` (computers use that).

### 3.1 Ready for several adapters

Only one adapter is built and tested now. These choices cost little today and avoid a rewrite:

- **One program per adapter.** BTstack handles one radio per process. The service will start one
  copy for each adapter, and one failing leaves the others running.
- **The adapter is named on the command line**, by its Windows device path, never "the first
  match". Two of the same model share a USB ID. With no adapter named, the program lists those it
  finds and stops; it never picks one.
- **Nothing is shared between copies:** each has its own data folder, log and temporary firmware
  settings file, given on the command line. A second copy for the same adapter or folder refuses
  to start.
- **A node is its adapter, not its port.** The serial comes from the adapter's own address, so a
  node keeps its name and settings on another extender. Some cheap adapters share one address:
  the service must notice two with the same serial and say so, not merge them.
- **An adapter can vanish** (an extender losing power or its cable). The program reports it and
  ends cleanly; the service starts it again when the adapter is back.
- **Extenders are tested before they are trusted.** They add delay and some only carry USB 1.1.
  Stage 4 repeats the report timing with the adapter on an extender.
- **Classic devices page the shared address**, so nodes that overlap can both answer. Adapters
  belong in different rooms, not side by side.

## 4. The main risk: reconnecting

The white list worked when it was started *before* the button press. A node can't simply do that:
when several nodes hear a device, the service picks one (`docs/room-choosing.md`). A PC node that
waits by itself would take devices meant for another room. The service also gives a `CONNECT`
only 5 s.

So stage 1 measures these, 10 reconnects each, same prompt, order mixed:

1. Scan, then direct connect (today's way), as the baseline.
2. Scan, then connect with the white list holding only that device.
3. Scan, then direct connect, cancelled after 1 s and tried again, within 5 s.

None reached 9 of 10. The sniffer showed why: after a short press the Xbox controller (firmware
before the 2026-12-17 update) advertised for only 0.1 to 0.3 s. The service's choice alone takes
150 ms, so hearing the device, choosing and then connecting is often too late. A fourth method,
"wait" (a white list connect always pending), is being tested.

### 4.1 Several nodes: choose at each press, and lose less time (proposed 2026-12-17, not built)

The owner prefers a first press that sometimes misses to one that goes to the wrong room. So no
node waits in advance; the service still chooses from that press's readings. These changes make a
miss rarer and the second press reliable. With adverts about 100 ms apart and 2 to 4 per press,
today's 150 ms leaves often one chance to connect, or none.

1. **Choose early.** Today the service always uses its whole window (`roaming.window_ms`, 150 ms),
   even with one node. Decide as soon as every connected node that could take the device has
   reported it, at once when there is only one such node.
2. **Shorter window** for when some node doesn't hear it: 50 ms, the lowest the setting allows.
   Each node then gives about one reading, so the choice is a little rougher; the 6 dB margin for
   the last node softens that. Measure over Wi-Fi: a late report is left out.
3. **Listen all the time while connecting.** Nodes now listen 30 of every 60 ms, so an advert can
   fall in the gap. Try 60 of 60 on a Pico first: on the Realtek adapter a full window did worse
   when the connect started after an advert (0 of 4), unexplained.
4. **After a miss, the chosen node keeps waiting**, for about 60 s instead of 5 s, for that device
   only. The other nodes keep reporting; if another is clearly better, stop the first, then start
   the second. The room comes from a press moments ago.
5. **Don't punish a miss.** A node whose connect times out is now skipped for 10 s
   (`REFUSED_AFTER_FAILURE`), so a second press in that time can go to a worse room, or nowhere
   with one node. For status 1 (stopped advertising), don't skip it. Keep the skip for the others.

1, 2 and 5 are in the service and help every kind of node. 3 and 4 need node firmware, and 4 a
longer limit in the protocol (`CONNECT`, §14). Classic devices aren't affected.

**In the PC node:** "wait" runs only for a device the service has just chosen this node for. A
success is checked again (device limit, refusing), and must not end another device's attempt.

**Measure:** first and second press, 10 each, on a Pico and on the adapter, before and after. Also
whether a press while the light still flashes makes the controller advertise again.

The first-try pairing failures get one change of their own: a 2 s link timeout, as the ESP32 has.

## 5. Stages

Each stage ends with a check. Don't start the next one until it passes.

**Stage 1: on its own.** The M1 source set (no tunnel) on the desktop, driven by its console.
- Pair an Xbox and a Classic controller, at the first try in at least 4 of 5.
- The reconnect comparison in §4.
- Both controllers sending at once for 30 s, sticks only: no gap over 100 ms.
- Reconnect after a real PC restart, after sleep, and after unplugging the adapter.
- Named adapter only: a wrong name, no name, and a second copy are each refused with a clear
  message.

**Stage 2: joined to the service.** The tunnel over pipes, and the service's addition.
- The node waits only for a device the service has just chosen it for (§4.1), never for all its
  paired devices.
- The node appears in the window and its devices work in Windows.
- Stopping the program: it is back by itself and the device reconnects.
- Stopping the service: the program ends too, and the adapter is free.

**Stage 3: sharing with the other nodes.** The shared identity and pairings from the service.
- The adapter takes the shared address, and shows its own again without it.
- A controller paired through a Pico node connects without pairing, and back again.
- Two nodes hear it: the service's choice is the one that connects, by the second press in 9 of 10.
- Carried to another room: it connects there, never to the old room. Also with the last-used node
  stopped.
- Both Low Energy and Classic devices, since each uses the address.

**Stage 4: trial.** Report timing once with the adapter on a USB extender, then a few days of
normal use. Count disconnects, failed reconnects and restarts.

After that, and only if wanted: a second adapter, installer, setup in the window, other
adapter models, Linux.

## 6. Who does what

- **Desktop's Claude:** writes and builds `firmware/pc/` there and runs the tests with the owner,
  since the adapter is there.
- **This side:** reviews each stage, and changes to shared files in `firmware/src` and `service/`.
- Cluster work is going on in `service/` in another session. Agree on timing with it before
  stage 2 touches `blueteeth-service.rs`.
- One writer per file at a time, because the folder syncs. Build folders stay outside it.
- Commits only when the owner asks.

## 7. Rules and open points

- **Keys.** The storage file holds pairing keys and the shared identity: private folder, readable
  by the owner only, never synced, logged or sent. BTstack's info log stays off. Pairings move
  between nodes only through the service, never by the console's `export`, which prints keys.
- **Only the chosen adapter** is ever opened (the wrapper in `tools/adapter-test/transport.c`).
- **The drop-firmware command** gets no answer from the adapter. Send it only when the address
  changes, wait 300 ms, then restart the radio and check the address.
- **Licence.** `LICENSE-EXCEPTION.txt` already allows combining Blueteeth with BTstack. BTstack
  itself is for non-commercial use only; the Raspberry Pi exception doesn't cover a PC. Fine for
  a private prototype; decide before releasing it.
- **Realtek's firmware files** are not in the repo. Check their licence before shipping them.
- **Names shown in the window** need the branding session's answer first.

## 8. Decided by the owner (2026-12-17)

1. The desktop runs the Blueteeth service itself, so the node uses pipes.
2. Stage 1 may start. One adapter for now; several on extenders is the direction.

## 9. Agreed for after the adapter test (owner, 2026-12-17)

1. **Pairing again can lose a working pairing** (all nodes): `hid_le_pair()` in
   `firmware/src/hid_le.c` forgets the old bond before it connects, so a refused or failed attempt
   loses it. Refuse while the device is connected, and forget the old bond only once the new link
   is up. Check `hid_classic_pair()` for the same.
2. **The three service changes in §4.1** (1, 2 and 5): decide on them with the test's results.

## 10. Stage 1 result (2026-12-17)

The Xbox controller's firmware was updated during the tests (it now reports version 0523, before
0509). Results before and after can't be pooled.

- **Before the update:** no method passed (best 7 of 10). The controller advertised for 0.3 s or
  less per press.
- **After it:** in two presses with the node stopped it advertised for 39.5 s and 8.5 s. With
  today's way of connecting ("direct", half window): 6 of 9 by the agreed rule, so not a pass;
  8 of 9 ended connected on one press. Two connected, dropped before encryption (reason 0x3E) and
  were back within about 0.5 s. One never connected: the controller sent six adverts in 0.5 s and
  stopped, with the connect pending for most of them. Unexplained. No rounds after a minute off.
- **"wait"** was built and checked without presses, but not tested with the updated controller.
  It stays in the code, switched off.
- **Owner's decision:** accept this and go on to stage 2. Misses are counted in normal use.
- **Moved into stage 2:** both controllers sending at once, unplugging the adapter, sleep, a PC
  restart, and pairing while the service is connected.
- **Unexplained:** one strong connect request to the controller while the node was stopped; two
  presses just after the update that the sniffer didn't record.

## 11. Stage 2 as built (2026-12-17)

**Node side** (`firmware/pc`, the tunnel variant): see `firmware/pc/README.md` for the options,
the exit codes and the test harness (`firmware/pc/test`).

**Service side** (`service/core/src/tunnel/child.rs`, started from `blueteeth-service.rs`):

- The adapters are listed in `adapters.toml`, beside `config.toml`; read once when the service
  starts. No file, no adapters. An unknown key is an error and nothing is started.

  ```toml
  [[adapter]]
  program  = 'C:\path\to\blueteeth-pc.exe'   # the tunnel variant; the Windows service runs only its own
  device   = '<the adapter''s device path>'
  data     = 'C:\path\to\its\own\data\folder'
  firmware = 'C:\path\to\the\realtek\files'
  log      = 'C:\path\to\node.log'           # optional
  ```

- One thread per adapter starts the program with `--tunnel`, waits up to 20 s for its first
  answer, reads its serial number from `NODE_BOARD`, and runs it as any other node. The window
  shows it as a node on USB for now.
- When the session ends the program's input is closed and it has 10 s to end before it is killed.
- After exit code 8 (a restart the service asked for) it is started again at once; after 2
  (arguments refused) not at all; otherwise after 1 s, doubling to 60 s, and from 1 s again after
  a run of 30 s or more.

**Not yet run with an adapter:** all of it. Tested here: the file, the exit codes, the waits and
the pipe reader (unit tests); the node's usage cases (harness, `--no-radio`).

**Open:** the service treats the node as a USB node and may offer it Wi-Fi setup, which it
answers with an error; a setup page in the window; the lock names in `pc_storage_windows.c` if the
service runs in another Windows session.

## 12. Next, once the service test passes: setup without hand-made files (owner, 2026-12-17)

The owner expected the installer to set the adapter up. To plan when the node has run under the
service on the desktop:

1. The installer includes the node program. Needs the owner's decision on BTstack's licence (§7).
2. A page in the window lists the adapters found and lets the owner choose one; the service writes
   `adapters.toml` itself and starts the node without a service restart.
3. Switching the chosen adapter's driver to WinUSB, and back. Never automatic: taking the adapter
   Windows itself uses would cut off its Bluetooth.
4. Realtek's firmware files: check their licence; ship them, or fetch them with the owner's yes.
5. Names shown in the window: ask the branding session first.

## 13. Setup from the window, as built (2026-12-17)

Items 1 to 4 of §12 are built; the owner chose a self-signed driver (as Zadig makes one).

- **Nodes page, "Adapters on this PC"** (only in the window on this PC; the routes are
  `lan::local_only`): each supported adapter plugged in, or listed in `adapters.toml`, with
  **Use as a node**, **Stop using** and **Give back to Windows**, and for one in use **Stop** /
  **Start** and **Restart**. An adapter Windows still uses asks first: Windows stops using it for
  its own Bluetooth. The card also shows what the service says about the program when it isn't
  simply running (its last exit in words, the wait before the next try, or that it gave up).
- **Stop / Start** set or clear `stopped = true` on the adapter's entry: kept set up, not run.
  **Restart** (`POST /api/v1/adapters/<key>/restart`) ends the program, whatever state its node is
  in, and starts it at once; a runner that gave up (the program refused its arguments) is
  replaced by a new one, so a stuck or offline software node needs no service restart.
- **Use as a node** (`service/src/web/adapters.rs`): if the adapter isn't on WinUSB,
  `software-node\blueteeth-winusb.exe install` runs (as SYSTEM, from the service). With libwdi it
  writes `blueteeth-winusb.inf` (provider "Blueteeth", Windows' `winusb.inf` inside) and its
  catalog into `%ProgramData%\Blueteeth\winusb-driver\`, makes a certificate for this PC
  ("Blueteeth adapter driver (this PC only)"), adds it to the machine's Root and TrustedPublisher
  stores, signs the catalog, **deletes the certificate's private key**, and installs the package.
  Success is judged by Windows' result: the adapter's driver comes from the Blueteeth package.
  Then the adapter is added to `adapters.toml` with its own data folder
  (`%ProgramData%\Blueteeth\adapter-<key>`) and log (`logs\adapter-<key>-node.log`).
- **The service watches `adapters.toml`** every 2 s: a new adapter starts, one that left the file
  ends (its node stops, the program's input closes). No restart.
- **Give back to Windows** (`/remove` with `give_back`): the adapter leaves the file, its node is
  removed from the Nodes page and from the cluster's list of nodes (`nodes/<serial>`), so no
  server shows it offline, then `blueteeth-winusb uninstall` removes
  the package, only if its provider is "Blueteeth" (never Zadig's or anyone else's), which
  reinstalls the best driver left, and removes the certificate from both stores. It affects every
  adapter of that model using the package.
- Only the supported models (`firmware/pc/pc_adapter.h`) are ever touched, by USB ID, so the PC's built-in
  Bluetooth isn't.
- Tested on the desktop with the helper alone (2026-12-17): install over Zadig's package, then
  uninstall back to it, then install again; certificates present without a private key, then
  removed; the node ran after each. Not yet tested: the page and the watcher with an installer
  build.

## 14. Linux (2026-12-23)

The same program with a second platform layer, `firmware/pc/linux/`. What differs from Windows:

- **The USB side** is BTstack's libusb transport, with calls wrapped (`pc_transport_libusb.inc`). The
  original finds the adapter by its ports only, on any bus, so every open is checked against the one
  adapter named. It never gave the kernel's driver back; `--give-back` does.
- **Firmware Linux loaded.** `btusb` has usually loaded linux-firmware's version first. When the node
  takes the adapter from it, it sends Realtek's drop command (`0xFC66`), so BTstack loads ours.
- **Several events in one read** are handed to BTstack one by one: on Windows too since 2026-12-25
  (§15), not yet tried there. `pc usb` counts them.
- **The locks** are names in Linux's abstract socket space: free the moment the program ends.
- **The chip check** (both systems): the first version answer must not be an RTL8761A or RTL8761C.
  Until this date the answer was read at the wrong offsets and never seen.

**Tested** in WSL 2 with an emulated RTL8761B on `vhci-hcd`, with the kernel's own `btusb` and `btrtl`
bound to it first. **Not tested:** a real adapter, and any controller.

## 15. Hearing better while it serves devices (plan, 2026-12-25)

**Status:** the measuring and step A are built (2026-12-25) and measured; B and D are built
(2026-12-31), not yet tried on an adapter.

**Measured** (one PC's adapter on Windows, the "hearing" lines of a week, active scanning):

| Devices connected | Time | Adverts heard a second | Longest silence, median |
|---|---|---|---|
| 0 | 116 h | 51.4 | 172 ms |
| 1 | 27 h | 15.5 | 672 ms |
| 2 | 2.5 h | 5.4 | 2390 ms |
| 3 | 0.9 h | 8.3 | 1000 ms |

So it's cause 1: a mouse nobody touched all night halved what was heard by itself. Cause 2 is ruled
out (none of 23 million adverts came behind another event), and nothing points at 3.

**Built for it**, for a PC's own adapter only (`HID_LE_SPARES_RADIO` in `firmware/src/hid_le.c`; the
boards work as before):

- **D.** A mouse or keyboard without input for 30 s is asked for a 30 ms interval instead of its
  own, usually 7.5 ms, and for its own again at the first input. Sleeping as long between replies as
  before, so its battery lasts as long. One that refuses, or asks for its own back, is left alone
  until it connects again. Never a controller. **The price:** after a pause the first movement comes up to
  30 ms later, and the mouse moves less smoothly for a few hundred ms until the change is made.
- **B.** Scan responses, which have names, are asked for only during a search.

Scan responses counted as adverts in the table, and don't any more: compare new numbers with new
ones for 0 connected, not with this table.

Still busy, and not helped by this: controllers in use, and Classic devices.

**What was seen.** A node on Windows with two or three devices connected gave no reading within
150 ms in 7 of 7 automatic choices for a controller beside it (about -50 dBm when it was heard). The
service now waits longer for a silent node (`docs/room-choosing.md`); this is about hearing it sooner.
Against a deaf radio: a keyboard was heard within the window while three others were connected.

**Possible causes, as thought of before measuring:**

1. **The radio is kept busy by idle devices.** `hid_le.c` asks for a 7.5 ms interval, latency 0, for
   every device on this node, also a mouse or keyboard nobody touches. Three devices are 400 radio
   appointments a second, and the adapter listens only in between. How the RTL8761B shares its time
   isn't documented.
2. **Heard, but lost on the way (Windows only).** When one USB read holds several events, BTstack gets
   only the first; Linux passes on all (§14). `pc usb` counts these; the count isn't known here.
3. **Crowded out.** The node listens actively and to everyone: each stranger's advert is reported,
   asked for more, and its answer reported too, over an event pipe that carries small packets. In a
   home with many Bluetooth devices the adapter may drop some.

**Measure first, without anyone pressing anything.** Strangers' adverts arrive all day. Every 10
minutes, and whenever the number of connected devices changes (after 30 s at least), the node logs a
line that begins with "hearing" (`firmware/pc/pc_hearing.c`): devices connected, adverts a second,
about how many senders, the longest silence, and how many adverts came right behind another event in
one USB read (those Windows used to lose). The window's Radio page (Diagnose) shows the
same live, for Pico and ESP32 nodes too, with the traffic and the channels each connection avoids
(`firmware/src/radio_watch.c`; it runs only while the page is open). Falling adverts as devices
connect mean 1; many right behind another event mean 2; a high steady count that doesn't fall means 3.

**Then, in this order, one at a time:**

| Step | Change | Could help | Risk |
|---|---|---|---|
| A | Windows: pass on every event in a read, as Linux does | 2 | Low: the code exists for Linux |
| B | Listen passively unless someone is searching or pairing | 3, some of 1 | Low: names come from pairing |
| C | Only paired devices reported (the adapter's filter list), unless searching | 3 | Medium: devices with changing addresses need all adverts, so not while one of those is paired |
| D | Slower interval (15 to 30 ms) for mice and keyboards idle for some seconds, back to 7.5 ms at the first input | 1 | Medium: the first movement may lag; some devices refuse or ask again |
| E | Listening gets a share by force: skip some appointments of idle links | 1 | High: depends on the adapter's firmware |

A and the measuring go in together: A is a fault whatever the cause. B next, then C or D by what the
numbers say. E only if nothing else does.

**Without code:** a second adapter or a Pico in the same place, serving few devices, would hear while
the first is busy. Not advised for Classic devices: both nodes answer the shared address (§3).

**Done when** a controller beside the node with three devices connected is heard within 150 ms in 9 of
10 presses, and input rates of the connected devices stay as they were.
