# Blueteeth: Bluetooth input roaming for a stationary Windows or Linux PC

**Status (2026-12-16):** built and released as Blueteeth 0.1.0 (node firmware 0.11.19 on the owner's two nodes). This plan is kept as the design record; what was built, and what changed on the way, is in `HANDOFF.md`, the `docs/` notes and the progress page (`docs/progress.html`).
**Coding standards:** see `docs/CODING_STANDARDS.md`; all code must follow it.
**Purpose of this document:** a handoff for the agent that will build the project. It records what we decided, why, what is still unverified, and the order to build in.

---

## 1. Goal

The owner has one PC that never moves (Windows today; **Linux must also be supported**) and USB extenders running from it to two rooms. Today, using a Bluetooth device in the other room means physically moving the Bluetooth adapter and re-pairing.

**The goal:** pair a Bluetooth device once, then use it in either room, as if it were connected in that room all along.

### Requirements
- **Device-agnostic:** any Bluetooth keyboard, mouse or game controller. The main use is **game controllers, keyboards and mice**.
- **Up to 5 devices active at once** (across the system, possibly all in one room).
- **No live roaming:** it is fine for a device to disconnect when it leaves one room and reconnect in the other. No mid-use handover.
- **No per-device hardware:** one board per room handles every device. The owner explicitly rejected "one board per device" designs.
- **Low latency:** it is used for gaming.
- **Host OS:** Windows 10/11 and Linux. The receivers are OS-independent; the service runs on both.

### Non-goals
- Non-Bluetooth wireless (Logitech Lightspeed/Bolt receivers, Xbox Wireless dongle mode).
- Controller audio (DualSense speaker or headset jack over Bluetooth).
- Live handover between rooms.

---

## 2. Hardware

| Item | Qty | Notes |
|---|---|---|
| **Pimoroni Pico Plus 2 W** (PIM726) | 2 (ordered) | RP2350B, Infineon **CYW43439** radio in a Raspberry Pi RM2 module, USB-C, 16 MB flash, 8 MB PSRAM, debug connector. One per room. **The owner will develop on one of them**, so there is no spare. |
| Raspberry Pi Debug Probe | 0 (recommended, about $12) | SWD debugging and UART logs without using the board's USB port, which is the port under test. Strongly recommended. |
| USB-C data cables | 2 | Must be data cables, not charge-only. |
| Existing USB extenders | 2 | Already installed, one per room, running to the Windows PC. Each board plugs into one and draws power from it. |

### Why this board
Our design needs **Classic Bluetooth, BLE and USB device mode on one board**:
- Classic Bluetooth is needed for Sony and Nintendo controllers.
- BLE is needed for most modern keyboards and mice, and for Xbox controllers.
- USB device mode lets the board appear to the PC as a USB device.

Only boards with the CYW43439 radio and an RP2040/RP2350 meet all three cheaply. Alternatives that were considered and rejected:
- **Raspberry Pi Zero 2 W:** too expensive at current street prices, and Linux is unnecessary here.
- **ESP32-S3, nRF52840:** BLE only.
- **Original ESP32:** no USB device mode.
- **Seeed XIAO RP2350, plain Pico 2:** no radio at all.
- **Linux PCs in each room:** viable, but needs a PC running in every room.

The Pico Plus 2 W uses the same radio and processor family as the reference **Pico 2 W**, so code and community projects for the Pico 2 W apply. The firmware should build for both boards. Release builds also cover the **Pico 2 W** and the original **Pico W** (RP2040, updated by USB drive only); what each supports is in `boards.md`.

---

## 3. Architecture

```
                         Room A                                     Windows PC
 ┌──────────────┐   BT   ┌──────────────────────┐  USB extender  ┌───────────────────────────────┐
 │ Controller,  │ ~~~~~> │ Pico Plus 2 W  (A)   │ ─────────────> │  Blueteeth service              │
 │ keyboard,    │        │ BTstack: BT host     │   (WinUSB      │  - talks to every node        │
 │ mouse...     │        │ TinyUSB: tunnel +    │    tunnel)     │  - controller translation     │
 └──────────────┘        │   fallback kbd/mouse │                │  - coordination between rooms │
                         └──────────────────────┘                │  - pairing database (master)  │
                         Room B                                  │  - USB/IP server on localhost │
                         ┌──────────────────────┐                │            │                  │
                         │ Pico Plus 2 W  (B)   │ ─────────────> │            ▼                  │
                         │ (same BT identity)   │                │  usbip-win2 driver            │
                         └──────────────────────┘                │            │                  │
                                                                 │            ▼                  │
                                                                 │  One virtual USB device per   │
                                                                 │  BT device, each with its     │
                                                                 │  real VID/PID and descriptor  │
                                                                 └───────────────────────────────┘
```

### 3.1 Key idea 1: one shared Bluetooth identity
A Bluetooth device remembers its host by the **host's address (BD_ADDR)** plus shared keys:
- Classic Bluetooth uses a **link key**.
- BLE uses an **LTK**, and the host's **IRK** and identity address.

If **every node uses the same address and has the same keys**, the device cannot tell them apart and connects to whichever is in range.

- The shared address is **node A's factory address**. Node B (and any future node) is configured to use it.
- The keys are made at pairing time on one node, then copied to all nodes by the Windows service.
- For BLE, BTstack derives its IRK from its own stored root keys (IR/ER). These must also be identical on all nodes, so they are part of the "identity" provisioned to each node.
- LE must use the **public** address (no random or private address for our own identity), so it matches across nodes.

### 3.2 Key idea 2: the Pico is a Bluetooth-to-USB tunnel; Windows creates the devices
A Pico can only be **one USB device with one VID/PID**. Native controller support (e.g. Steam treating a DualSense as a real DualSense) needs each controller to show up with **its own VID/PID**. So the Pico does not present the Bluetooth devices itself in normal operation:

1. The Pico is the Bluetooth host for up to 5 devices. It forwards each device's **raw HID report descriptor, IDs and reports** over a single USB link to the Windows service.
2. The **Windows service runs a USB/IP server on 127.0.0.1**. It serves **one virtual USB device per Bluetooth device**, with that device's descriptor and VID/PID, or a translated USB-native form (see §6).
3. **usbip-win2** (an existing, open-source, signed driver) attaches each virtual device. Windows sees independent, ordinary USB HID devices.
4. Output reports (rumble, LEDs, lightbar, adaptive triggers, feature reports) flow back the same way.

Why this design:
- No custom kernel driver, so no driver signing.
- No limit of one identity per Pico.
- Devices attach and detach independently, so connecting a new device never interrupts the others.
- Controller translation lives in the service, where it is easy to write and update.
- The service sees every node, so it is the natural place for coordination.

### 3.3 Fallback: keyboard and mouse work without the service
The Pico also always exposes a **fixed composite HID keyboard and mouse** of its own. When the service is **not** connected (BIOS, login screen before the service starts, or a service crash), the Pico parses incoming keyboard and mouse reports with the BTstack HID parser and re-emits them through these fixed interfaces. When the service connects and requests tunnel mode, the fallback interfaces go idle. Switching modes **must not** require USB re-enumeration.

Controllers need the service; they have no fallback.

### 3.4 Choosing a node when several are in range (signal-based arbitration)
When a device is in range of more than one node, the device should end up on the node with the best signal and the others should ignore it. What is possible depends on the Bluetooth type, because Bluetooth only exposes a device's signal strength before connection for BLE.

**Arbitration happens only when a device connects.** Once connected, the other nodes cannot hear the device: connected BLE devices normally stop advertising, and a Classic link hops on the owning node's timing. That matches the requirement (no live roaming).

**BLE devices (most keyboards and mice, Xbox controllers): true strongest-signal selection**
1. A bonded BLE device that wakes up advertises (undirected, or directed to the shared address). Every node in range sees the advertisement and its RSSI in dBm.
2. Each node sends `ADV_SEEN(addr, rssi)` to the service and does **not** connect on its own.
3. The service collects reports for a short window (~100–200 ms), picks the strongest node, and sends `CONNECT(addr)` to that node only.
4. The window must stay short. High-duty directed advertising lasts only ~1.28 s before the device drops to slow advertising, which delays the connection.

**Classic devices (DualSense, DS4, Switch Pro): reject weak links**
A Classic device reconnects by paging the host address. Whichever node answers first wins, and that depends on scan timing, not signal. The HCI connection request carries no RSSI, so a node cannot compare signal before accepting. Instead:
1. A node accepts the connection, then samples link quality and RSSI (`HCI_Read_RSSI` / `HCI_Read_Link_Quality`) for ~1–2 s.
2. If the link is below a threshold, it disconnects the device, tells the service, and **denies that device on itself for ~10 s**, so the device's next page reaches another node.
3. If no other node connects within that window, the deny expires and any node may accept again, so a device is never locked out.
4. This prevents a device latching onto a far, marginal node. When both nodes are comfortably in range, whichever answers first is fine.
- Classic RSSI is often reported relative to the "golden receive power range" rather than in absolute dBm, and may be coarse on the CYW43439. That is enough for a "too weak" test but must be verified (§8).

**Rules that apply to both**
- RSSI is noisy: bodies, walls and how the device is held swing it by 5–10 dB. **Average** several readings, and prefer a different node only if it is better by a clear **margin** (start at 6 dB). Otherwise prefer the **node the device used last**.
- Make thresholds and margins configurable in the service, since node placement (behind the PC, in a cabinet) shifts readings.
- Without the service, nodes fall back to first-come, with the Classic weak-link drop still active, so a device is never stranded.

**Later option (not v1): weak-link handoff.** If a connected device's link at its owning node stays below threshold for several seconds, the node deliberately disconnects it, so it reconnects to a better node. That approximates roaming without live handover. It needs hysteresis and a cooldown so a device in a dead spot doesn't bounce between nodes.

---

## 4. Components to build

Suggested repository layout:

```
blueteeth/
  firmware/      C, Pico SDK 2.x, BTstack + TinyUSB (bundled with the SDK), CMake
  service/       Cross-platform service (Rust), run as the signed-in user, plus a local web UI
  protocol/      Tunnel protocol spec (single source of truth), with code generated or shared by both sides
  tools/         Provisioning CLI, test harnesses, latency measurement
  docs/          This plan, test procedures, results
```

### 4.1 Firmware (each Pico)
- **Bluetooth (BTstack):**
  - Classic HID host (`hid_host` API).
  - BLE HID host (HOGP; BTstack `hids_client`).
  - Inquiry and BLE scan, filtered to keyboards, mice and gamepads.
  - Secure Simple Pairing, with passkey display/entry forwarded to the service.
  - Legacy PIN fallback (e.g. `0000`).
  - Up to 5 simultaneous connections. Verify capacity in test M3.
  - Query the **PnP / Device ID SDP record** on Classic connections to get the real VID/PID. A known pitfall: [the DualSense gets misidentified without it](https://github.com/joypad-ai/joypad-os/pull/263).
- **Identity:** override the BD_ADDR. The Pico SDK transport (`pico-sdk/src/rp2_common/pico_cyw43_driver/btstack_hci_transport_cyw43.c`) currently calls `hci_set_bd_addr()` with the Wi-Fi MAC + 1; replace that value with the provisioned shared address. Also provision the LE IR/ER root keys.
- **Pairing storage:** BTstack TLV in flash (`pico_btstack_flash_bank`), holding:
  - Classic link keys and the LE device database.
  - Cached HID descriptors and device metadata, so a node can present a device immediately even if it was paired in the other room.
- **USB (TinyUSB), one composite device:**
  - A **vendor-class bulk interface** for the tunnel, using **MS OS 2.0 descriptors so Windows binds WinUSB automatically** (no driver install). On Linux the service opens it through usbfs; ship a udev rule granting access to the node's VID/PID.
  - Fixed fallback **keyboard** (boot protocol plus an NKRO report) and **mouse** HID interfaces.
  - A unique USB serial number from the flash unique ID, so the service can tell nodes apart.
- **Connection policy** (set by the service): per-device accept or deny.
  - **Classic:** on an incoming connection request from a device that another node holds, reject it.
  - **BLE:** only initiate connections to bonded devices allowed on this node.
  - **Signal-based arbitration** (§3.4):
    - BLE: when the service is connected, do **not** auto-connect. Report advertisements from bonded devices with RSSI, and connect only when the service says so. Without the service, auto-connect first-come.
    - Classic: after accepting a connection, measure link quality and drop weak links.
  - **Disable controller-level auto-connect** (filter accept list auto-connect) in arbitration mode, or the radio connects before the service can decide.
- **Status LED:** idle, pairing, connected (count), error.
- **BOOTSEL button:** standalone pairing (pair the first eligible device found in pairing mode).
- **Logging:**
  - UART through the Debug Probe.
  - BTstack HCI dump in PacketLogger format, which opens in Wireshark.
  - A tunnel log message type.
- **Maintenance:** a tunnel command to reboot into the bootloader for firmware updates.
- Wi-Fi is **not used** in v1, to avoid Wi-Fi/Bluetooth coexistence latency on the shared antenna.
- **Later option (owner request, 2026-12-15): nodes on Wi-Fi instead of USB.** The tunnel protocol already suits it: frames carry their own length and CRC and the receiver resyncs, so the same frames can run over TCP. Open questions to settle first: Wi-Fi/Bluetooth coexistence on the shared CYW43439 antenna (measure M3a capacity and M3b latency with Wi-Fi on), power (a USB charger still needed), pairing the node to the PC securely (TLS or a pre-shared key; the tunnel must not be open to the LAN unauthenticated), and how the service finds nodes (mDNS). Not before v1 works over USB.

### 4.2 Service (Windows and Linux)
- One Rust codebase. **Built (2026-12-17) on Windows: the service is a Windows service named
  "Blueteeth", started at boot as LocalSystem** (`service/core/src/winservice.rs`), so nodes and devices
  work before anyone signs in. What was chosen from the plan below: the window token and port file
  are in `%ProgramData%\Blueteeth Window\`, readable by the Users group and changeable only by
  SYSTEM and Administrators (any signed-in user may open the window; owner decision); the signing
  key moved into the data folder, `%ProgramData%\Blueteeth\signing`, under the service; the
  Windows service uses the `windows-service` crate (owner approved). The installer registers the
  service, and the tray no longer starts it when the service is installed (docs/packaging.md). Run
  without `--service` it is still an ordinary program (development runs). Linux still uses the
  per-user unit; a system unit is not built yet. The text below is the plan and reasoning, and the
  "Today" bullets describe how it ran before 2026-12-17 and how Linux runs now.
- **Before 2026-12-17 it ran as the signed-in user, from sign-in, not from boot** (2026-12-16):
  - **Windows:** `blueteeth-service.exe` was an ordinary program in the user's session, not a Windows service.
    The tray icon starts at sign-in from this user's `Run` key (Settings → General → Start with Windows) and
    started the service installed beside it if that wasn't answering when the tray started. Nothing ran before someone signed in, and
    signing out stopped it.
  - **Linux:** a **systemd user service** (`blueteeth.service` in `/usr/lib/systemd/user/`), enabled for every
    user by the package; attaching as root goes through a separate system unit (docs/packaging.md).
  - Why (before the Windows service): the service needed the user's session for the window token (`%LOCALAPPDATA%\Blueteeth\window-token`,
    beside it the `window-port` file), the signing key (`%LOCALAPPDATA%\Blueteeth\signing`), and running
    usbip-win2 so devices attach for that user.
- **Moving to a Windows service** (running from boot, under its own account) needed (built 2026-12-17 on Windows):
  - **Token location.** A service account has its own `%LOCALAPPDATA%` (under `C:\Windows\ServiceProfiles\…`
    or `system32\config\systemprofile`), which the tray can't read. The token and port file would move to a
    folder the service writes and only the intended users can read, such as `%ProgramData%\Blueteeth\window`
    with an ACL for the Users (or a chosen group's) SID, or be handed out per user over a local named pipe
    that checks the caller's identity. Either way, "anyone who can read the token controls Blueteeth" must stay
    true only for the intended users.
  - **Data-folder ACL.** `private_files::protect_data_folder` today grants `%ProgramData%\Blueteeth` to *this
    user*, SYSTEM and Administrators. Running as LocalService (or a virtual account `NT SERVICE\Blueteeth`) the
    grant would go to that account instead, and the signed-in user would lose direct access to
    `config.toml` and the logs; the window remains the way to change settings, and the "folder not private"
    check must test for the service account rather than the current user.
  - **The signing key.** Today it lives in the developer's `%LOCALAPPDATA%`. A service would keep signing
    out of the service (the key stays with the user who makes releases and firmware) and read only the
    public key, or keep the private key in the data folder under the service account.
  - **The tray talking to it.** The tray would stop starting the service (the Service Control Manager does,
    at boot, with restart on failure) and instead show "service stopped" with a button that asks for
    elevation to start it. It still finds the window's port and token, from the new location above.
    Notifications stay in the tray, which runs in the user's session.
  - **usbip-win2 from session 0.** Attaching from a service runs in session 0; devices appear for the whole
    PC, which is what USB/IP does anyway, but this needs testing with usbip-win2 (attach, detach,
    `--stop-all` at shutdown).
  - **Installer.** Register the service (`sc create` or the installer's service table), with its account,
    recovery actions and the data-folder ACL, and remove the tray's start-the-service fallback.
  - Linux would move from the user unit to a system unit the same way (a `blueteeth` user, `/var/lib/blueteeth`,
    the token readable by a group), only if running before sign-in is wanted there too.
- **UI:** a small **local web page** (served on 127.0.0.1) for pairing and status, so one UI works on both OSes. An optional per-OS tray icon only opens that page.
- Talks to every node over USB using the cross-platform **`nusb`** crate (WinUSB on Windows, usbfs on Linux), and handles hot-plug.
- **Virtual device backends** behind one trait, chosen per OS:
  - **Windows: USB/IP + usbip-win2** (described below).
  - **Linux: uhid** (`/dev/uhid`), the kernel's built-in virtual HID interface. No extra driver. See §6 for why this removes controller translation on Linux.
  - **Linux fallback: USB/IP + the kernel's `vhci-hcd`**, using the same USB/IP server as Windows. Use it if a uhid issue turns up.
- **Pairing database (master copy):** bond records, device metadata and cached descriptors, plus the shared identity. Store keys encrypted at rest (DPAPI on Windows; a root-only file, optionally via the Secret Service / kernel keyring, on Linux).
  - When a node pairs a device, it sends the record to the service, which pushes it to all other nodes.
  - Forgetting a device removes it everywhere.
  - Node provisioning: a new node gets the identity and all bonds.
- **USB/IP server on 127.0.0.1** (Windows backend, and Linux fallback) emulating one full-speed USB device per active Bluetooth device. It must implement:
  - USB/IP `OP_REQ_DEVLIST`, `OP_REQ_IMPORT`, `CMD_SUBMIT`/`RET_SUBMIT` and `CMD_UNLINK`.
  - Control transfers: GET_DESCRIPTOR (device, configuration, string, HID, report), SET_CONFIGURATION, SET_IDLE, SET_PROTOCOL, GET_REPORT/SET_REPORT (input, output, feature).
  - Interrupt IN: hold pending URBs and complete them when reports arrive.
  - Interrupt OUT: forward to the node.
  - Attach and detach through usbip-win2 (Windows) or `usbip attach` / sysfs (Linux), using the CLI or library.
- **Coordination:** the service decides which node owns each device.
  - When a node reports a connection, the service marks that node as the owner and sets "deny" for that device on all other nodes.
  - On disconnect, it clears the deny on all nodes.
  - If two nodes connect the same device at once, the first one wins and the other is told to drop it.
  - **Arbitration (§3.4):** collect `ADV_SEEN` reports for BLE devices and send `CONNECT` to the strongest node. Track Classic weak-link drops and their temporary denies. Keep per-device "last node" history and configurable thresholds and margins.
- **Translation layer** (§6) between raw Bluetooth reports and the presented USB device. Windows only; on Linux devices are passed through as Bluetooth devices.
- **Per-device settings:** presentation mode (passthrough, native profile, or Xbox 360) and a friendly name.
- Both nodes present a device with **the same identity**: the same VID/PID and the same serial, derived from the Bluetooth address. The OS and Steam then treat it as one device regardless of room.

### 4.3 Tunnel protocol (Pico ↔ service), first sketch
The link carries framed messages over USB bulk endpoints (WinUSB on Windows, usbfs on Linux). Multi-byte fields are **little-endian** (both ends are little-endian; USB/IP itself is big-endian by spec). Each frame is `type u8 | len u16 | payload`, plus a sequence number and timestamp for latency measurement. Every message that concerns a specific device carries a device index (`dev`).

| Direction | Message | Purpose |
|---|---|---|
| Node → service | `HELLO` | Node serial, firmware version, capabilities |
| Service → node | `SET_IDENTITY` | Shared BD_ADDR, LE IR/ER |
| Service → node | `BOND_PUSH` / `BOND_DELETE` | Sync pairing records |
| Node → service | `BOND_NEW` | A device was paired on this node |
| Service → node | `SCAN_START` / `SCAN_STOP`, `PAIR(addr)` | Pairing UI |
| Node → service | `SCAN_RESULT`, `PAIR_PROMPT` (passkey), `PAIR_RESULT` | Pairing UI |
| Service → node | `PAIR_INPUT` | User's passkey answer |
| Service → node | `POLICY(addr, accept/deny, duration)` | Coordination |
| Service → node | `ARBITRATION(on/off, thresholds)` | Enable signal-based arbitration and set its parameters |
| Node → service | `ADV_SEEN(addr, rssi)` | A bonded BLE device is advertising (§3.4) |
| Service → node | `CONNECT(addr)` | This node won arbitration; connect now |
| Node → service | `LINK_QUALITY(addr, rssi, quality)` | Periodic link quality of connected devices |
| Node → service | `WEAK_DROP(addr)` | Node dropped a weak Classic link and is denying the device for a while |
| Service → node | `MODE(tunnel/fallback)` | Hand off from the fallback HID |
| Node → service | `DEV_CONNECTED` (addr, transport, VID/PID/version, name, report descriptor) | |
| Node → service | `DEV_DISCONNECTED` | |
| Node → service | `INPUT_REPORT` (report bytes) | |
| Service → node | `OUTPUT_REPORT` (report type, ID, bytes) | Rumble, LEDs |
| Service → node | `GET_FEATURE` / `SET_FEATURE` | Feature reports |
| Node → service | `FEATURE_RESULT` | Feature report replies |
| Both | `PING`/`PONG`, `LOG` | Liveness and diagnostics |
| Service → node | `REBOOT_BOOTLOADER` | Firmware update |

The protocol must handle reports larger than one USB packet (e.g. a 78-byte DualSense Bluetooth report vs 64-byte full-speed packets).

---

## 5. Pairing flow (user's view)

1. Put the device in pairing mode.
2. Open the Blueteeth web page (or its tray icon), click **Add device**, and choose a room or node.
3. The node scans; matching devices appear in the list.
4. Pick one. If the device needs a passkey (common for keyboards), the web page shows it and the user types it on the keyboard.
5. The service stores the record and syncs it to every node.
6. Done. The device reconnects in either room.

**Standalone pairing:** press BOOTSEL on a node, and it pairs with the first eligible device it finds. The record syncs to the service the next time the service connects.

**Note:** pairing a device to Blueteeth replaces its pairing with the PC's built-in Bluetooth, because most devices remember one host. Multi-host devices (e.g. Logitech Easy-Switch) can use one slot for Blueteeth.

---

## 6. Device support strategy

**On Linux (uhid backend):** create each virtual device with `BUS_BLUETOOTH`, the device's real VID/PID and its raw Bluetooth descriptor and reports. The kernel's own drivers then bind exactly as for a directly paired device (`hid-playstation` for DualSense/DS4, `hid-nintendo` for Switch Pro/Joy-Con, `hid-microsoft`/xpadneo for Xbox BLE), so **no translation layer is needed on Linux**. Verify each family, since a few drivers check the transport.

**On Windows (USB/IP backend):** three presentation modes, chosen per device. A family profile is the default when one exists; otherwise the device uses passthrough.

1. **Generic passthrough (default).** Present the device's own descriptor and VID/PID, and forward reports unchanged. Covers all standard keyboards and mice, generic gamepads, and unknown future devices.
2. **Family profiles.** Present the controller exactly as its wired USB version, so games and Steam treat it natively:
   - **Sony DualSense / DualSense Edge / DS4:**
     - Input: Bluetooth reports (`0x31` / `0x11`) become USB reports (`0x01`).
     - Output: USB reports (`0x02` / `0x05`) become Bluetooth `0x31` / `0x11` with CRC32.
     - Keep gyro, touchpad, rumble, lightbar and adaptive triggers.
   - **Nintendo Switch Pro / Joy-Con:** USB mode, including the `0x80` USB handshake commands that Steam expects.
   - **Microsoft Xbox (BLE models):** present as a wired **Xbox 360 controller** (VID 045E, PID 028E, vendor class FF/5D/01), so Windows' `xusb22` driver gives XInput. A real Xbox controller over USB uses Microsoft's GIP protocol, not HID, so presenting a USB Xbox One/Series controller is out of scope.
     - Found in M4: under generic passthrough the triggers (Simulation Controls Accelerator/Brake usages) don't appear in Windows' generic game controller driver, so passthrough alone is not acceptable for Xbox controllers.
   - **Valve Steam Controller:** to research (BLE mode, what Steam expects over USB).
   - **Out of scope (owner, 2026-12-15): DualShock 3.** Pairing needs a USB host to write the host address, it uses no Bluetooth security, and stock Windows barely supports it even wired.
   - Research notes for each family: `docs/research/controllers-*.md`.

**Controller profile order (from the research, 2026-12-15).** Hardware the owner can test: Xbox Series (BLE), Switch Joy-Con pair, Joy-Con 2 pair. Everything else is written from other projects' documented formats and marked untested until tried on a real controller.

| # | Work | Needs | Testable here |
|---|---|---|---|
| 1 | **Xbox, all firmware:** pick the layout from the descriptor (W: 0x02E0/8BitDo X-input, 10 buttons, Z/Rz triggers; A: 0x02FD/Elite 0x0B05, Brake/Accel, View on Consumer AC Back; B: BLE 5.x, done). Never pass Xbox pads through: `xinputhid` gives XInput only to Microsoft's own Bluetooth/GIP devices. Elite paddles and Share have no Xbox 360 slot (later: a small companion HID device). Elite 2 BLE wants acknowledged writes. | service only | Series (B) |
| 2 | **`GET_REPORT` in the tunnel** (service asks, node reads with `hid_host_send_get_report` / HOGP read, replies). | protocol, firmware, service | yes |
| 3 | **Generic gamepads → Xbox 360 by default:** a Game Pad/Joystick collection with two sticks, a hat and ≥10 buttons, no wheel/flight usages. Wheels, flight and arcade sticks pass through. Per-device override; never present both. | service | with any generic pad |
| 4 | **PlayStation:** DS4 (easiest), DualSense, DualSense Edge as their wired USB versions, HID interface only (no audio). Needs #2 for gyro calibration and DualSense firmware info. Never forward pairing or firmware-update writes. | service (+#2) | no |
| 5 | **Switch Pro Controller and Joy-Con pair → a virtual wired Pro Controller (057E:2009)** (owner wants the Switch Pro explicitly); the service runs the init sequence, answers the USB `0x80` handshake and Steam's device-info/SPI reads from a cache. NSO pads use the same code. | service | Joy-Con pair |
| 6 | **Steam Controllers (2015 BLE 0x1106, 2026 BLE 0x1303) → Xbox 360**, lizard mode off by feature writes (2026: resend every 3 s or disable the watchdog). Presenting the wired Steam Controller to Steam needs #2 and is risky (firmware pushes); later. | service | no |
| 7 | **Joy-Con 2 / Switch 2 Pro:** new node firmware (plain GATT client to Nintendo's service, ATT MTU ≥ 67, no SMP; Nintendo's own pairing for reconnect), presented as a Switch Pro Controller. Gyro scale and rumble encoding to measure. | firmware + service | Joy-Con 2 pair |

| 8 | **Wii U Pro Controller** (owner wants it, 2026-12-15) → Xbox 360: it has no wired form to present. Needs Wii-style binary-PIN pairing in the node firmware (PIN = host address bytes) and the Wiimote extension protocol. | firmware + service | no |

**Later (owner, 2026-12-15):** Joy-Con can be used as **single controllers or as a pair**, chosen in a GUI that opens from the tray icon. Today an L and R on one node always merge (step 5). The GUI and its configuration options are to be worked out with the owner later; check the branding side chat before GUI decisions.

Not planned: Wii Remote, DualShock 3.

**Required for v1 (owner, 2026-12-15): all common controllers must work as intended** — Xbox and PlayStation for certain, ideally the Steam Controller, plus generic gamepads. Nintendo Switch controllers are wanted but **low priority**. "As intended" means every control (triggers included), the input path games and Steam expect (XInput for Xbox; native DualSense/DS4 and Switch Pro support in Steam), and extras such as rumble. Each family is checked control by control in Windows before it counts as supported.
3. **"Act as Xbox 360" (opt-in, any controller).** Map any gamepad to an emulated Xbox 360 controller for maximum game compatibility. This loses gyro and other extras.

**Known limitations to accept:**
- Bluetooth limits polling rate (about 125–133 Hz for mice), the same as direct pairing.
- Some vendor configuration apps check the connection type and may complain; input still works.
- Wii Remotes have non-standard pairing. Special-case them later if wanted.

---

## 7. Build order and milestones

**Tests M1–M3 are go/no-go tests. Do them before building anything else.** Each one validates a core assumption on its own.

**About testing:** the building agent cannot touch hardware. The owner flashes the boards, pairs devices and runs Windows tests. For every hardware step, the agent must write **exact step-by-step instructions** and say **what to report back** (logs, screenshots, observations).

### M0: Toolchain
- Pico SDK 2.x builds for the Pico Plus 2 W. Verify the board definition name; it is expected to be `pimoroni_pico_plus2_w_rp2350`.
- Blink, UART logging, and the BTstack HCI dump all working.
- Document the flash procedure: hold BOOTSEL and drag the UF2, or use `picotool`.

### M1: Address cloning (go/no-go)
- Firmware with a hard-coded shared BD_ADDR (node A's factory address) and fixed LE IR/ER.
- Pair a BLE keyboard or mouse to node A, then copy the bond to node B. Hard-code it, or use a debug command.
- **Pass:** with node A unplugged, the device reconnects to node B **without re-pairing**.
- Repeat with a **Classic** device (e.g. a DualSense or DS4) if the owner has one.
- **If it fails:**
  - First investigate CYW43439 vendor commands, and the timing of the address write in the HCI init sequence.
  - The last resort is a split design per room: an original ESP32 for Bluetooth (address settable in software) plus the Pico for USB, linked by UART.

### M2: Virtual devices on the host (go/no-go)
- **Linux:** create a uhid mouse that moves in a circle; then a uhid device with `BUS_BLUETOOTH` and a DualSense VID/PID to confirm `hid-playstation` binds. This can be developed and tested without the boards.

**Windows (usbip-win2):**
- A minimal USB/IP server on 127.0.0.1 presenting a fake HID mouse that moves in a circle.
- **Verify:**
  - usbip-win2 installs **without test-signing mode**.
  - Attach and detach can be automated.
  - Latency is measured.
  - The mouse works in Windows.
- **Stretch goal:** present a fake Xbox 360 controller (045E:028E) and confirm `xusb22` binds and XInput sees it.
- **If it fails:** fall back to presenting keyboards and mice directly on the Pico's composite USB device, and use ViGEmBus for controllers. ViGEmBus is retired but still signed, and only emulates Xbox 360 and DS4. Discuss with the owner before choosing.

### M3: Five simultaneous connections (go/no-go)
- Connect 5 devices to one node, with at least 2–3 controllers if available.
- Measure end-to-end report latency and jitter using the tunnel timestamps.
- **If radio capacity is insufficient:** support 2 nodes per room, with the service splitting devices between them. The owner would need to buy another board.

### M4: Generic passthrough end-to-end
- One node, a BLE keyboard and mouse: Bluetooth → tunnel → service → virtual USB device. Output reports work too (keyboard LEDs).

### M5: Fallback HID mode
- Keyboard and mouse work with the service stopped, and the handoff to tunnel mode happens with no re-enumeration.

### M6: Pairing and sync
- Tray app pairing flow, including passkey entry, plus BOOTSEL standalone pairing, bond sync to node B, and forget-device. Then a two-room test.

### M7: Coordination
- The service owns devices, and the policy prevents both nodes from taking the same device in the overlap zone. Test by standing where both rooms are in range and power-cycling the device repeatedly.
- This first-come behaviour is also the fallback for M7b, so build it first.

### M7b: Signal-based arbitration (§3.4)
- **BLE:** `ADV_SEEN` reports, a service-side arbitration window, `CONNECT`.
  - **Pass:** near room A's node, the device connects to A every time; near B, to B. Measure the extra connect delay, with a target under 300 ms.
- **Classic:** a weak-link drop with a temporary deny.
  - **Pass:** at the edge of node A's range but close to node B, the device ends up on B within a few seconds, and never gets locked out when only one node can hear it.
- First, log raw RSSI from both nodes while walking a route through the house. Use that data to pick the initial threshold and margin, and to confirm that the CYW43439 reports usable Classic RSSI.
- Later option: weak-link handoff (§3.4).

### M8: Family profiles
- In order of the devices the owner owns: Sony, then Xbox, then Nintendo.
- Validate with a gamepad tester, Steam's controller settings, and the owner's games.

### M9: Polish
- Service installer and auto-start, firmware update through the tray, status UI, documentation.

---

## 8. Open questions and assumptions to verify

| # | Item | Confidence | Resolved by |
|---|---|---|---|
| 1 | CYW43439 accepts a custom public BD_ADDR via `hci_set_bd_addr`, and devices reconnect across nodes | Medium-high | M1 |
| 2 | usbip-win2 current release is signed and installs without test mode; localhost attach works | Medium-high | M2 |
| 3 | `xusb22` binds to a usbip-win2 virtual Xbox 360 device | Medium | M2 stretch |
| 4 | One CYW43439 sustains 5 HID connections with acceptable latency | Medium | M3 |
| 5 | Pico SDK board definition name for the Pico Plus 2 W | High | M0 |
| 5a | CYW43439 reports usable RSSI for BLE advertisements (expected) and for Classic links (may be coarse or relative-only) | BLE high; Classic medium | M7b |
| 5b | Devices still connect reliably when nodes delay BLE connection by ~100–200 ms for arbitration | High | M7b |
| 3a | Linux kernel drivers (`hid-playstation`, `hid-nintendo`, Xbox BLE) bind to uhid devices created with `BUS_BLUETOOTH` | Medium-high | M2 (Linux) |
| 6 | Kernel anti-cheat in the owner's games tolerates usbip-win2 virtual devices | Unknown | Owner testing |
| 7 | Owner's exact device list (which family profiles are needed first) | **Ask the owner** | |
| 8 | Windows version (10 or 11) | **Ask the owner** | |

---

## 9. References

- Pico SDK BTstack transport, where the BD_ADDR is set: `raspberrypi/pico-sdk` → `src/rp2_common/pico_cyw43_driver/btstack_hci_transport_cyw43.c`
- Forum thread on manually setting the Pico W Bluetooth address: https://forums.raspberrypi.com/viewtopic.php?t=351093
- Prior art: Pico 2 W Bluetooth-to-USB bridges (BTstack + TinyUSB):
  - DS5 Bridge: https://github.com/SundayMoments/DS5_Bridge
  - Pico 2 W DualSense host: https://github.com/Pim-Hartendorp/Raspberry-pi-pico-2W-DS5-host
  - Pico DS4 bridge: https://github.com/Oscarchoi/pico-ds4-bridge
- DualSense PnP SDP pitfall: https://github.com/joypad-ai/joypad-os/pull/263
- Bluepad32 (Bluetooth gamepad host for Pico W / ESP32): https://github.com/ricardoquesada/bluepad32
- HID Remapper (Bluetooth → USB on Pico W): https://github.com/jfedor2/hid-remapper
- usbip-win2: https://github.com/vadimgrn/usbip-win2
- Pimoroni Pico Plus 2 W overview: https://www.cnx-software.com/2024/10/05/pimoroni-pico-plus-2-w-combines-rp2350b-mcu-with-raspberry-pi-rm2-wi-fi-and-bluetooth-module/
