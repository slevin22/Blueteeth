# BT Roam: Bluetooth input roaming for a stationary Windows PC

**Status:** Design agreed, hardware ordered, nothing built yet.
**Purpose of this document:** a handoff for the agent that will build the project. It records what we decided, why, what is still unverified, and the order to build in.

---

## 1. Goal

The owner has one Windows PC that never moves and USB extenders running from it to two rooms. Today, using a Bluetooth device in the other room means physically moving the Bluetooth adapter and re-pairing.

**The goal:** pair a Bluetooth device once, then use it in either room, as if it were connected in that room all along.

### Requirements
- **Device-agnostic:** any Bluetooth keyboard, mouse or game controller. The main use is **game controllers, keyboards and mice**.
- **Up to 5 devices active at once** (across the system, possibly all in one room).
- **No live roaming:** it is fine for a device to disconnect when it leaves one room and reconnect in the other. No mid-use handover.
- **No per-device hardware:** one board per room handles every device. The owner explicitly rejected "one board per device" designs.
- **Low latency:** it is used for gaming.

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

The Pico Plus 2 W uses the same radio and processor family as the reference **Pico 2 W**, so code and community projects for the Pico 2 W apply. The firmware should build for both boards.

---

## 3. Architecture

```
                         Room A                                     Windows PC
 ┌──────────────┐   BT   ┌──────────────────────┐  USB extender  ┌───────────────────────────────┐
 │ Controller,  │ ~~~~~> │ Pico Plus 2 W  (A)   │ ─────────────> │  BT Roam service              │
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

---

## 4. Components to build

Suggested repository layout:

```
bt-roam/
  firmware/      C, Pico SDK 2.x, BTstack + TinyUSB (bundled with the SDK), CMake
  service/       Windows service + tray app (recommended: Rust; C#/.NET is an acceptable alternative)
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
  - A **vendor-class bulk interface** for the tunnel, using **MS OS 2.0 descriptors so Windows binds WinUSB automatically** (no driver install).
  - Fixed fallback **keyboard** (boot protocol plus an NKRO report) and **mouse** HID interfaces.
  - A unique USB serial number from the flash unique ID, so the service can tell nodes apart.
- **Connection policy** (set by the service): per-device accept or deny.
  - **Classic:** on an incoming connection request from a device that another node holds, reject it.
  - **BLE:** only initiate connections to bonded devices allowed on this node.
- **Status LED:** idle, pairing, connected (count), error.
- **BOOTSEL button:** standalone pairing (pair the first eligible device found in pairing mode).
- **Logging:**
  - UART through the Debug Probe.
  - BTstack HCI dump in PacketLogger format, which opens in Wireshark.
  - A tunnel log message type.
- **Maintenance:** a tunnel command to reboot into the bootloader for firmware updates.
- Wi-Fi is **not used** in v1, to avoid Wi-Fi/Bluetooth coexistence latency on the shared antenna.

### 4.2 Windows service and tray app
- Runs as a **Windows service from boot**, with a separate tray UI for pairing and status.
- Talks to every node over WinUSB, and handles hot-plug.
- **Pairing database (master copy):** bond records, device metadata and cached descriptors, plus the shared identity. Store keys encrypted with DPAPI.
  - When a node pairs a device, it sends the record to the service, which pushes it to all other nodes.
  - Forgetting a device removes it everywhere.
  - Node provisioning: a new node gets the identity and all bonds.
- **USB/IP server on 127.0.0.1** emulating one full-speed USB device per active Bluetooth device. It must implement:
  - USB/IP `OP_REQ_DEVLIST`, `OP_REQ_IMPORT`, `CMD_SUBMIT`/`RET_SUBMIT` and `CMD_UNLINK`.
  - Control transfers: GET_DESCRIPTOR (device, configuration, string, HID, report), SET_CONFIGURATION, SET_IDLE, SET_PROTOCOL, GET_REPORT/SET_REPORT (input, output, feature).
  - Interrupt IN: hold pending URBs and complete them when reports arrive.
  - Interrupt OUT: forward to the node.
  - Attach and detach through usbip-win2, using its CLI or library.
- **Coordination:** the service decides which node owns each device.
  - When a node reports a connection, the service marks that node as the owner and sets "deny" for that device on all other nodes.
  - On disconnect, it clears the deny on all nodes.
  - If two nodes connect the same device at once, the first one wins and the other is told to drop it.
- **Translation layer** (§6) between raw Bluetooth reports and the presented USB device.
- **Per-device settings:** presentation mode (passthrough, native profile, or Xbox 360) and a friendly name.
- Both nodes present a device with **the same identity**: the same VID/PID and the same serial, derived from the Bluetooth address. Windows and Steam then treat it as one device regardless of room.

### 4.3 Tunnel protocol (Pico ↔ service), first sketch
The link carries framed messages over WinUSB bulk endpoints. Each frame is `type u8 | len u16 | payload`, plus a sequence number and timestamp for latency measurement. Every message that concerns a specific device carries a device index (`dev`).

| Direction | Message | Purpose |
|---|---|---|
| Node → service | `HELLO` | Node serial, firmware version, capabilities |
| Service → node | `SET_IDENTITY` | Shared BD_ADDR, LE IR/ER |
| Service → node | `BOND_PUSH` / `BOND_DELETE` | Sync pairing records |
| Node → service | `BOND_NEW` | A device was paired on this node |
| Service → node | `SCAN_START` / `SCAN_STOP`, `PAIR(addr)` | Pairing UI |
| Node → service | `SCAN_RESULT`, `PAIR_PROMPT` (passkey), `PAIR_RESULT` | Pairing UI |
| Service → node | `PAIR_INPUT` | User's passkey answer |
| Service → node | `POLICY(addr, accept/deny)` | Coordination |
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
2. Open the tray app, click **Add device**, and choose a room or node.
3. The node scans; matching devices appear in the list.
4. Pick one. If the device needs a passkey (common for keyboards), the tray app shows it and the user types it on the keyboard.
5. The service stores the record and syncs it to every node.
6. Done. The device reconnects in either room.

**Standalone pairing:** press BOOTSEL on a node, and it pairs with the first eligible device it finds. The record syncs to the service the next time the service connects.

**Note:** pairing a device to BT Roam replaces its pairing with the PC's built-in Bluetooth, because most devices remember one host. Multi-host devices (e.g. Logitech Easy-Switch) can use one slot for BT Roam.

---

## 6. Device support strategy

Three presentation modes, chosen per device. A family profile is the default when one exists; otherwise the device uses passthrough.

1. **Generic passthrough (default).** Present the device's own descriptor and VID/PID, and forward reports unchanged. Covers all standard keyboards and mice, generic gamepads, and unknown future devices.
2. **Family profiles.** Present the controller exactly as its wired USB version, so games and Steam treat it natively:
   - **Sony DualSense / DualSense Edge / DS4:**
     - Input: Bluetooth reports (`0x31` / `0x11`) become USB reports (`0x01`).
     - Output: USB reports (`0x02` / `0x05`) become Bluetooth `0x31` / `0x11` with CRC32.
     - Keep gyro, touchpad, rumble, lightbar and adaptive triggers.
   - **Nintendo Switch Pro / Joy-Con:** USB mode, including the `0x80` USB handshake commands that Steam expects.
   - **Microsoft Xbox (BLE models):** present as a wired **Xbox 360 controller** (VID 045E, PID 028E, vendor class FF/5D/01), so Windows' `xusb22` driver gives XInput. A real Xbox controller over USB uses Microsoft's GIP protocol, not HID, so presenting a USB Xbox One/Series controller is out of scope.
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

### M2: Windows virtual device via usbip-win2 (go/no-go)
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
