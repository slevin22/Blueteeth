# Nintendo controllers: research for Roam BT family profiles

Researched 2026-12-15. Byte layouts are given in my own words and tables. Source tags in
brackets refer to the Sources section at the end (for example [DN-BT], [SDL-SW]). Anything
not confirmed from a source is marked **UNCONFIRMED**.

## Summary (easiest first)

| # | Controller | BT type | What Roam BT needs | Blockers / big unknowns |
|---|---|---|---|---|
| 1 | **Switch Pro Controller** | Classic HID | Existing `hid_host` path is enough. Service puts the controller in 0x30 mode at connect, caches device info and SPI calibration, then presents a virtual USB `057E:2009`. It emulates the USB-only `0x80` handshake locally and passes `0x01`/`0x10` output and `0x21` replies through. | No GET_REPORT is needed: the protocol is output report then input `0x21` reply. Must answer USB-only `0x80 xx` commands locally (no BT equivalent). Must meet SDL's ~100 ms reply window, or answer cached subcommands locally. Must rate-limit subcommands toward BT. |
| 2 | **NSO SNES / N64 / Genesis** | Classic HID | Same code as Pro. Device type byte 0x0B/0x0C/0x0D. No IMU, so skip IMU calibration. Wired USB PIDs exist (`0x2017`, `0x2019`, `0x201E`). | Wired USB behaviour of these pads (does `0x80` handshake work?) is **UNCONFIRMED**. Genesis reports PID `0x2017` over BT [HN]. |
| 3 | **Joy-Con L / R (and NSO NES L/R)** | Classic HID | Same protocol as Pro. No stand-alone USB form exists. Present each as a virtual USB HID `057E:2006`/`2007` answering the `0x80` handshake (SDL accepts this, since SDL keys off VID/PID and the status reply), and let SDL/Steam combine the pair in software. | Steam's behaviour with a *USB* Joy-Con PID is **UNCONFIRMED**. The alternative (virtual charging grip `0x200E`) is not documented well enough. Only BT sends Joy-Con data in practice. |
| 4 | **Third-party "Pro Controller" pads** (8BitDo, PowerA, HORI) | Classic HID | Same as Pro, with tolerance for missing subcommands and garbage calibration (type 0x06 "licensed Pro"). | Each vendor's quirks differ. |
| 5 | **Wii U Pro / Wii Remote** | Classic HID with Wiimote protocol and non-standard PIN pairing | No wired USB form. Would need a non-family profile (present as Xbox 360 or Switch Pro), plus binary-PIN legacy pairing in firmware. | Pairing PIN is the binary host or remote BD_ADDR. Not a family profile. |
| 6 | **Switch 2: Joy-Con 2, Pro Controller 2, NSO GameCube** | **BLE, proprietary GATT (not HOGP)**, SMP not supported | **New node firmware**: a custom GATT client for service `ab7de9be-89fe-49ad-828f-118f09df7fd0`. It needs no SMP, an optional proprietary pairing (command 0x15), the command protocol over write characteristics, notifications for input. A wired USB form exists (HID interface plus vendor bulk interface), so a family profile is possible: present the wired USB device and translate bulk commands to BLE command writes. | Non-HID BLE needs new firmware. Windows' bthport limits the connection interval, but that is irrelevant here because the Pico is the host. The 5 ms console interval is below the spec minimum; the Pico can use 7.5 ms. SDL/Steam drive the wired version through a **vendor bulk interface via libusb/WinUSB**, so Windows driver binding on the virtual device is a risk. The IMU format in reports 0x07-0x0A and the rumble encoding are only partly known. Steam: Pro 2 and GC over USB supported since Nov 2025. Joy-Con 2 in Steam is **UNCONFIRMED**. |

**Owner hardware (update):** the owner has a pair of original Joy-Con and a pair of Joy-Con 2.
These are the only testable Nintendo devices. Deep dives are in **§12 (Joy-Con pair)** and
**§13 (Joy-Con 2 over BLE)**.

Recommended presentations:
- **Joy-Con pair:** first, one virtual **Switch Pro Controller (057E:2009)** merged in the
  service. Optionally, a "native" mode with two virtual USB Joy-Cons that SDL combines itself.
- **Joy-Con 2 pair:** first, the same virtual **Switch 1 Pro Controller**, converted from the
  Joy-Con 2 BLE report 0x05. A wired Switch 2 presentation is a later option. It is blocked on
  WinUSB binding and on SDL's USB-only motion format.

Overall: Switch 1 family (rows 1-4) fits the current architecture with **no firmware change**.
The service needs a per-device state machine that (a) initialises the controller over BT itself,
(b) caches device info and SPI regions, (c) answers USB-only and cached requests locally, and
(d) forwards everything else with rate limiting. Switch 2 requires **new firmware** (custom
GATT client) and is the hardest. It is also the newest and least documented.

---

## 1. Switch 1 family: shared identity

| Device | BT | BT VID:PID (SDP Device ID / HID) | USB VID:PID | Device-type byte (0x02 reply / SPI 0x6012 / `81 01` status) |
|---|---|---|---|---|
| Joy-Con (L) | Classic | 057E:2006 | none (only via grip) | 0x01 |
| Joy-Con (R) | Classic | 057E:2007 | none (only via grip) | 0x02 |
| Pro Controller | Classic | 057E:2009 | 057E:2009 | 0x03 |
| Joy-Con charging grip | n/a | n/a | 057E:200E | n/a (reports the docked Joy-Con types) |
| SDL virtual combined pair | n/a | n/a | 057E:2008 (SDL-internal ID only) | n/a |
| "Licensed Pro" (third-party) | Classic | varies, often 057E:2009 | varies | 0x06 |
| NSO NES (L) / (R) | Classic | 057E:2006 / 2007 | none | 0x09 / 0x0A |
| NSO SNES | Classic | 057E:2017 | 057E:2017 | 0x0B |
| NSO N64 | Classic | 057E:2019 | 057E:2019 | 0x0C |
| NSO Sega Genesis / Mega Drive | Classic | 057E:**2017** over BT (same as SNES) | 057E:201E | 0x0D |

Sources: PIDs from SDL `usb_ids.h` [SDL-IDS]. Type bytes from hid-nintendo [HN] and SPI notes
[DN-SPI] (0x01-0x03). Genesis BT PID quirk from [HN]. Identify NSO and NES pads by the
**type byte, not the PID** [HN]. NES pads share Joy-Con PIDs.

SDL also defines HVCLeft/HVCRight (Famicom) and LicProController types [SDL-SW]. Numeric values
for HVC are **UNCONFIRMED** (believed 0x07/0x08).

---

## 2. Switch 1 Bluetooth side

### 2.1 Pairing and connection with a BTstack host

- Pairing: hold the sync button, discover, then a normal Classic HID connection. PC hosts (BlueZ,
  Windows) pair with standard SSP. **UNCONFIRMED** which IO capability the controller reports;
  "just works" is expected. The link key is stored by the host. The controller stores up to a few
  hosts in SPI 0x2000 (host type byte 0x24: Switch = 0x68, PC = 0x08) [DN-SPI].
- Reconnection: after pairing, pressing a button makes the controller **page the last host**. The
  host must accept an incoming ACL connection plus incoming HID control (PSM 0x11) and interrupt
  (PSM 0x13) channels. BTstack `hid_host` supports incoming connections. The node must accept them
  and reuse the stored link key. Linux users report "works on first pair, must re-pair after
  disconnect" on some BlueZ versions [ARCH-1]. Treat reconnection as a test item.
  **UNCONFIRMED** for BTstack.
- Default report mode after connect is **0x3F simple** (button-event driven) [DN-SUB][SDL-SW].
  The host must send subcommand 0x03 arg 0x30 to get the 60 Hz-ish full report.
- **Rate limiting is mandatory.** hid-nintendo says subcommands or rumble sent too fast "can cause
  bluetooth controller disconnections". It sends only just after an input report arrives (4 ms
  offset), with a minimum spacing of **60 ms over BT** and 20 ms over USB. It falls back to a 25 ms
  legacy limiter. Rumble is sent every 50 ms [HN]. SDL writes rumble at most every 30 ms and
  refreshes every 50 ms [SDL-SW].
- HID protocol mode: the controllers are report-mode HID. Whether they accept or need SET_PROTOCOL
  from BTstack is **UNCONFIRMED**. Use report mode and don't rely on boot fallback.
- Disconnect or sleep: subcommand 0x06 (HCI state) arg 0x00 disconnects (controller sleeps). 0x01
  or 0x04 reboots and reconnects. 0x02 enters pairing mode [DN-SUB]. A Switch sends subcommand
  `08 00` (shipment low-power off) after every connection [DN-SUB]. It is optional for PC.
- Some users see random disconnects tied to rumble load or particular adapters [KBZ][ARCH-2]. The
  Pico's CYW43439 is untested. **UNCONFIRMED**.

### 2.2 Output reports (host to controller)

BT output reports have 49 bytes of payload after the report ID in SDL's framing. USB uses 64-byte
reports [SDL-SW]. Layout per [DN-BT]:

| Byte | 0x01 (rumble + subcommand) | 0x10 (rumble only) |
|---|---|---|
| 0 | report ID 0x01 | report ID 0x10 |
| 1 | packet counter, low nibble, 0x0-0xF, +1 per packet | same |
| 2-5 | rumble, left actuator (4 bytes) | same |
| 6-9 | rumble, right actuator (4 bytes) | same |
| 10 | subcommand ID | (not present) |
| 11.. | subcommand arguments | |

- Neutral rumble: `00 01 40 40 00 01 40 40` [DN-BT][SDL-SW]. Each 4-byte side packs a 9-bit
  high-band frequency/amplitude pair and a low-band pair. The encoding tables are in dekuNukem
  `rumble_data_table.md`. **Roam BT does not need to encode rumble for Switch 1.** USB and BT use
  identical bytes, so pass them through.
- Other output IDs: 0x11 (MCU/NFC/IR request plus rumble), 0x12 (unknown), 0x03 (MCU firmware
  update). Do not forward 0x03 [DN-BT].
- The USB-only output ID 0x80 is covered in §3.2.

### 2.3 Subcommands a host uses

| ID | Purpose | Args | Reply (in 0x21) |
|---|---|---|---|
| 0x01 | BT manual pairing (3 steps) | `01`+host addr / `02` / `03` | step 2 returns the LTK XOR 0xAA [DN-SUB] |
| 0x02 | Device info | none | see §2.5. ACK byte 0x82 (**UNCONFIRMED** from sources read. SDL only requires bit 0x80 set) |
| 0x03 | Set input report mode | 1 byte: 0x30 full, 0x31 NFC/IR, 0x3F simple | ACK 0x80 |
| 0x04 | Trigger elapsed time | none | 7 × u16, 10 ms units |
| 0x06 | HCI state | 0x00 / 0x01 / 0x02 / 0x04 | |
| 0x08 | Shipment low-power state | 0x00 / 0x01 | |
| 0x10 | SPI flash read | u32 LE address, u8 size (max 0x1D) | ACK 0x90, echo address (4) + size (1), then data [DN-SUB] |
| 0x21 / 0x22 | NFC/IR MCU config / state | | ACK 0xA0 (for 0x21) |
| 0x30 | Player lights | low nibble = on, high nibble = flash. On USB, flash behaves as on | |
| 0x38 | HOME LED pattern | 25-byte pattern (byte 0 = mini-cycle count/duration, byte 1 = start intensity / repeat count ...) | |
| 0x40 | Enable IMU | 0x00 / 0x01 | |
| 0x41 | IMU sensitivity | gyro range, accel range, gyro rate, accel AA filter (defaults 03 00 01 01) | |
| 0x48 | Enable vibration | 0x00 / 0x01 | |
| 0x50 | Battery voltage | none | ACK 0xD0, u16 LE (×2.5 = mV) |

Unused subcommands reply `80 xx 03` [DN-SUB].

**Host init sequences observed:**

- hid-nintendo [HN]: (USB only: 0x80 02, 0x80 03, 0x80 02, 0x80 04) → 0x02 device info → SPI
  reads for stick calibration (user then factory) → SPI reads for IMU calibration → 0x40 01 →
  0x03 30 → 0x48 01 → later 0x30 player LEDs and 0x38 home LED. Failures of 0x40/0x03/0x48 are
  fatal except for licensed Pros.
- SDL [SDL-SW]: InitDevice sends 0x02 (BT) or 0x80 01 status (USB) to get the type and MAC.
  OpenJoystick then runs `BTrySetupUSB` (USB: 0x80 02 must succeed, 0x80 03 tolerated, 0x80 02
  tolerated, 0x80 04 sent without waiting). Next come stick calibration SPI reads, IMU calibration
  SPI reads (skipped for NES/SNES/N64/Genesis/HVC), 0x48 01, input mode (0x03), 0x40 (sensors),
  0x30 player LED, and 0x38 home LED.
  SDL keeps the first-seen report mode. Wired devices are never put in 0x3F mode ("break in that
  mode"). BT defaults to simple unless enhanced reports are on (Joy-Cons default to full).
  Retries: 5 attempts (20 for the charging grip). Each reply wait is 100 ms. A reply must be ID
  0x21 with the matching subcommand ID and ACK bit 0x80 set. SPI replies must also echo the
  address and a length ≥ requested.
- Steam's exact sequence is closed source. **UNCONFIRMED**, but expected to match SDL closely,
  since SDL's driver came from Valve.

### 2.4 Input reports (controller to host)

Common header for 0x21 / 0x30 / 0x31 [DN-BT][SDL-SW] (offsets include the report ID at byte 0):

| Byte | Field |
|---|---|
| 0 | report ID |
| 1 | timer / counter (u8, increments) |
| 2 | high nibble: battery level (8 full, 6 medium, 4 low, 2 critical, 0 empty; +1 = charging). Low nibble: connection info (bits 1-2: 3 = Joy-Con, 0 = Pro/grip; bit 0 = Switch/USB powered) |
| 3 | right buttons: Y 0x01, X 0x02, B 0x04, A 0x08, SR 0x10, SL 0x20, R 0x40, ZR 0x80 |
| 4 | shared: Minus 0x01, Plus 0x02, R-stick 0x04, L-stick 0x08, Home 0x10, Capture 0x20, (unused 0x40), Charging-grip 0x80 |
| 5 | left buttons: Down 0x01, Up 0x02, Right 0x04, Left 0x08, SR 0x10, SL 0x20, L 0x40, ZL 0x80 |
| 6-8 | left stick, 2 × 12-bit: X = b6 \| (b7 & 0x0F) << 8; Y = (b7 >> 4) \| b8 << 4 |
| 9-11 | right stick, same packing |
| 12 | vibrator input report ("ready for next rumble" code) |
| **0x30**: 13-48 | IMU: 3 frames × 12 bytes; each frame is accel X, Y, Z then gyro X, Y, Z as int16 LE, raw (uncalibrated) |
| **0x21**: 13 | ACK byte (bit 7 = ACK; low 7 bits = reply data type) |
| **0x21**: 14 | subcommand ID being answered |
| **0x21**: 15-49 | reply data (max 35 bytes) |
| **0x31**: 49-361 | NFC/IR MCU data |

Notes:
- The Joy-Con (L) has no right-stick data and the Joy-Con (R) has no left-stick data. Their bytes
  are filler. Only the relevant half of bytes 3/5 is used.
- Frame timing: 3 IMU samples about 5 ms apart per report. Report period is about 15 ms (Joy-Cons
  BT and USB, Pro USB) or about 8 ms (Pro BT) [HN].
- Over USB, input reports are 64 bytes (ID + 63) [TK-DESC]. Over BT, 0x30 is ID + 48 bytes and 0x21
  is ID + 49. Pad with zeros when converting BT to USB.
- **0x3F simple report** (BT default) [DN-BT][SDL-SW]: byte 1-2 buttons (byte 1: Down, Right,
  Left, Up, SL, SR in the Joy-Con sideways layout; byte 2: Minus, Plus, LS, RS, Home, Capture,
  L/R, ZL/ZR). Byte 3 is the hat (8 = neutral). Bytes 4-7 are the left stick and 8-11 the right
  stick as u16 LE (Pro only; Joy-Cons fill). Roam BT should not present 0x3F on USB. It should
  switch the controller to 0x30 at connect.

### 2.5 0x02 device info reply data (at 0x21 byte 15) [DN-SUB]

| Data byte | Field |
|---|---|
| 0-1 | firmware version (e.g. 03 48 = 3.72 in decimal/hex mix. Pass through) |
| 2 | device type (table §1) |
| 3 | always 0x02 |
| 4-9 | controller BD_ADDR, **big-endian** |
| 10 | always 0x01 |
| 11 | colour flag: 0x01 = use SPI colours |

### 2.6 SPI flash calibration and identity (read with 0x10) [DN-SPI][SDL-SW]

| Address | Size | Content |
|---|---|---|
| 0x6000 | 16 | serial number, ASCII (first byte ≥ 0x80 means none) |
| 0x6012 | 1 | device type |
| 0x601B | 1 | colour info present flag (0x01) |
| 0x6020 | 24 | factory IMU calibration: accel origin XYZ, accel sensitivity XYZ, gyro origin XYZ, gyro sensitivity XYZ (12 × int16 LE) |
| 0x603D | 9 | factory **left** stick calibration. Decoded order: X max-above-centre, Y max, X centre, Y centre, X min-below-centre, Y min |
| 0x6046 | 9 | factory **right** stick calibration. Decoded order: X centre, Y centre, X min, Y min, X max, Y max (**different order from left**) |
| 0x6050 / 0x6053 / 0x6056 / 0x6059 | 3 each | body / button / left grip / right grip RGB |
| 0x6080 | 24 | 6-axis horizontal offsets (hid-nintendo / SDL do not depend on it) |
| 0x6086 / 0x6098 | 18 each | stick parameters (dead-zone = u16 #2, range ratio = u16 #3) |
| 0x8010 | 2 + 9 | user left stick calibration, valid if magic `B2 A1` |
| 0x801B | 2 + 9 | user right stick calibration, magic `B2 A1` |
| 0x8026 | 2 + 24 | user IMU calibration, magic `B2 A1` (SDL checks word 0xA1B2 LE) |
| 0x2000 | 0x1000 | pairing records (do not expose or modify) |

Each 9-byte stick block holds six 12-bit values in three 3-byte groups:
v0 = b0 | (b1 & 0xF) << 8, v1 = b1 >> 4 | b2 << 4. SDL treats 0xFFF as uninitialised and falls
back to centre 2048, extent 0.7 × centre [SDL-SW]. Factory IMU defaults if blank: accel 16384 /
gyro 13371 scale [HN].

SDL reads: 0x603D (18 bytes), 0x8010 (22 bytes), 0x6020 (24 bytes), 0x8026 (20 bytes) [SDL-SW].
hid-nintendo reads equivalent ranges. Steam additionally reads colours and the serial
(**UNCONFIRMED**). **Recommendation:** at BT connect, the service reads and caches 0x6000-0x606F,
0x6080-0x60A9 and 0x8010-0x803F (about 10 reads of 29 bytes). It can then answer any SPI read inside
those ranges locally, and forward the rest.

---

### 2.7 The rumble a console sends, packed [MC-HD]

What §2.2 calls a frame is one of several packings. A console uses them all, up to three steps in the four bytes
of an actuator, and **most steps say how much to change**, so a reader has to follow every packet. Read as a
little-endian u32, bits 30-31 say which packing; 0 is nothing.

A band's strength and pitch are kept as powers of two in steps of 1/32: strength from -8 (off) to 0 (full), pitch
from -2 to 2 around 160 Hz (low band) and 320 Hz (high band).

| Bits 30-31 | Also | Content, from the lowest bit |
|---|---|---|
| 1 | bits 0-19 zero | One step: high 20-24, low 25-29 |
| 1 | bits 0-1 zero | **Stands on its own**: high pitch 2-8, high strength 9-15, low pitch 16-22, low strength 23-29 |
| 1 | else | Three steps, the first with one value: band in bit 0 (1 high), pitch or strength in bit 2 (1 pitch), its 7 bits in 23-29; then the other steps: high 13-17, low 18-22; high 3-7, low 8-12 |
| 2 | bits 0-9 zero | Two steps: high 20-24, low 25-29; high 10-14, low 15-19 |
| 2 | else | Two steps, the first with a value |
| 3 | | Three steps: high 20-24, low 25-29; high 10-14, low 15-19; high 0-4, low 5-9 |

The 5-bit steps:

| Code | Does |
|---|---|
| 0 | Off, at the band's own pitch |
| 1-11 | Strength 0, -0.5, … -5 |
| 12-16 | Pitch -0.375, -0.1875, 0, 0.1875, 0.375 |
| 17-31 | Change both: strength by 4, 1, 0, -1 or -4 (of 32), three codes each; within the three, pitch by 1, 0, -1. 24 changes nothing |

7-bit strength: 0 off; 1-15 from -7.5 in steps of 0.25; 16-31 from -3.94 in steps of 0.0625; 32-127 up to 0 in
steps of 0.031. 7-bit pitch: 64 is the band's own, a step is 1/32.

`firmware/src/pro_rumble.c` follows this. Facts only were taken from [MC-HD] (GPL-2.0); the code is our own.
**Not verified** against a capture from a Switch 2.

## 3. Switch 1 USB side to present

### 3.1 Wired Pro Controller descriptors (from a capture in [TK-DESC])

| Field | Value |
|---|---|
| bcdUSB | 2.00 |
| Class / SubClass / Protocol | 0 / 0 / 0 (per interface) |
| bMaxPacketSize0 | 64 |
| idVendor / idProduct | 0x057E / 0x2009 |
| bcdDevice | 0x0200 in the bytes (comment says 4.00; other dumps show 2.10, so it varies by firmware) |
| Strings | 1 "Nintendo Co., Ltd." / 2 "Pro Controller" / 3 "000000000001" |
| Configuration | 1 config, 1 interface, bmAttributes 0xA0 (bus-powered, remote wakeup), bMaxPower 0xFA (500 mA), wTotalLength 41 |
| Interface 0 | HID 0x03/0x00/0x00, 2 endpoints |
| HID descriptor | bcdHID 1.11, country 0, report descriptor length 203 (0xCB) |
| EP 0x81 | interrupt IN, 64 bytes, bInterval 8 |
| EP 0x01 | interrupt OUT, 64 bytes, bInterval 8 |

HID report descriptor content [TK-DESC]:
- Application collection Joystick. Input ID 0x30: 14 buttons + 2 pad bits, 4 × 16-bit axes
  (X, Y, Z, Rz), a 4-bit hat, 4 more buttons, then 52 constant bytes. This "pretty" layout **does
  not match the real 0x30 payload**, which is the vendor layout in §2.4.
- Vendor page 0xFF00: input 0x21 (63 bytes), input 0x81 (63 bytes). Outputs 0x01, 0x10, 0x80,
  0x82 (63 bytes each).

The gist gives the 203 descriptor bytes as data. Copy them from the gist and verify the length
is 0xCB. A capture from a real wired Pro (Wireshark USBPcap) would be better still, but the owner
does not have one.

Consequence: Windows' generic HID or DirectInput parsing of a wired Pro gives wrong axes. Real
wired Pros are effectively Steam/SDL-only on Windows (**UNCONFIRMED** in detail). Over BT, Windows
sees a 0x3F-based descriptor and plain DirectInput works.

### 3.2 USB-only 0x80 commands (output report 0x80, reply input report 0x81)

[DN-USB][SDL-SW][HN]. A virtual device must answer these itself. There is no BT equivalent.

| Host sends | Meaning | Virtual device must reply |
|---|---|---|
| `80 01` | status / connection info | `81 01 00 <type> <6-byte BD_ADDR, reversed (LSB first)>`, padded to 64. Example from a real Joy-Con R: `81 01 00 02 57 30 ea 8a bb 7c` for 7C:BB:8A:EA:30:57 |
| `80 02` | handshake with BT chip over UART | `81 02` (pad). SDL treats no reply as "not USB" and **fails open** on a USB device |
| `80 03` | switch UART to 3 Mbit | `81 03` |
| `80 04` | force USB HID only, no timeout | **no reply**. Start streaming 0x30 reports |
| `80 05` | allow timeout / revert to BT | no reply documented. Stop streaming (optional) |
| `80 06` | reset (sends a UART command) | none documented |
| `80 91 ..` / `80 92 ..` | raw UART pre-handshake / pass-through | **UNCONFIRMED**. Not used by SDL/hid-nintendo; ignore |

Real Joy-Con status sample from [DN-USB]: byte 2 is 0x00 (meaning unknown), byte 3 is the type.
SDL reverses the MAC from this reply [SDL-SW]. Use the real controller's BD_ADDR (the node knows
it), so SDL's serial and Steam's identity are stable across BT and USB.

### 3.3 Subcommands over USB

Identical framing to BT, carried in 64-byte reports: host writes output 0x01 (counter, 8 rumble
bytes, subcommand, args) or 0x10 (rumble only); the device answers with input 0x21 (same layout as
§2.4, padded to 64). After `80 04`, the device streams 0x30 continuously. A real wired Pro also
interleaves 0x21 replies between 0x30 reports.

What SDL sends on connect over USB and what the virtual device must do:

| Request | Answer source |
|---|---|
| `80 01`, `80 02`, `80 03`, `80 04` | **local** (§3.2) |
| 0x01 + sub 0x02 (Steam, and SDL on BT; SDL on USB uses `80 01`) | **local from cache** (0x02 reply captured at BT connect) |
| 0x01 + sub 0x10 SPI read in cached range | **local from cache** |
| 0x01 + sub 0x10 outside cache | forward to BT, relay 0x21 |
| 0x01 + sub 0x03 (0x30) | ACK locally (`80 03`). The service already keeps the BT side in 0x30 |
| 0x01 + sub 0x40 / 0x41 / 0x48 / 0x30 / 0x38 | forward to BT (rate-limited). ACK locally at once (`80 <id>`) to stay inside SDL's 100 ms window. Coalesce repeated LED writes |
| 0x01 + sub 0x06 (HCI state, e.g. Steam "turn off controller") | forward. The BT link will drop. Hot-unplug the virtual device |
| 0x01 + sub 0x01 (pairing) / 0x08 / NFC/MCU 0x21-0x2B | 0x01 and 0x08: ACK locally, do not forward (don't let a PC host rewrite pairing). MCU: forward if supporting NFC/IR, else reply `80 <id> 03` |
| 0x10 rumble | forward to BT as 0x10 (renumber the counter), throttled to about every 15-30 ms, latest wins |

### 3.4 Joy-Con on USB

A Joy-Con has no USB data interface on its own (its rail connector is UART). Wired PC use is
only through the **charging grip `057E:200E`** [SDL-IDS]. SDL treats the grip as a Switch device
with 20 write attempts. Within SDL, single Joy-Cons are VID/PID `2006`/`2007` regardless of
transport. SDL combines an L and an R into one virtual gamepad (internal PID `0x2008`)
[SDL-IDS][SDL-SW]. The combine hint is `SDL_HINT_JOYSTICK_HIDAPI_COMBINE_JOY_CONS`, default on;
the name is from memory and **UNCONFIRMED** from the fetched excerpt. Vertical mode is
`SDL_HINT_JOYSTICK_HIDAPI_VERTICAL_JOY_CONS`. Steam combines Joy-Cons via a user gesture in the UI
(**UNCONFIRMED** detail).

**Options for Roam BT:**
1. (Recommended to try first) Present each Joy-Con as its own virtual USB HID device `057E:2006` /
   `2007`, reusing the Pro descriptor with product string "Joy-Con (L)"/"(R)", and implement the
   §3.2 handshake with type 1/2. SDL will open it as a USB Switch device, since its USB-vs-BT
   decision is the `80 02` handshake reply. Combining then happens in SDL/Steam as for BT.
   **UNCONFIRMED** whether Steam accepts Joy-Con PIDs on USB.
2. Present a virtual charging grip `200E`. The grip's descriptor set and how it multiplexes two
   Joy-Cons are **UNCONFIRMED** (not documented in the sources read).

---

## 4. Conversion summary (Switch 1)

| Direction | BT | USB | Action |
|---|---|---|---|
| In | 0x30 (49 B) | 0x30 (64 B) | pad. Optionally set connection nibble bit 0 (powered) as a real wired device would (**UNCONFIRMED** that anyone checks it) |
| In | 0x21 (50 B) | 0x21 (64 B) | pad and relay, unless it answers a request the service already answered locally (then drop) |
| In | 0x3F | none | should not occur after init. If seen, re-send 0x03 0x30 |
| In | 0x31 NFC/IR (362 B) | does not fit 64 B | NFC/IR over a USB presentation is **not feasible as-is**. Real wired Pro NFC behaviour is **UNCONFIRMED** |
| Out | 0x01 / 0x10 | 0x01 / 0x10 | per §3.3 (local vs forward), renumber counter, rate-limit |
| Out | none | 0x80 xx | local only |
| Out | none | 0x82 (in descriptor) | purpose **UNCONFIRMED**; ignore |

GET_REPORT: not needed. Feature report 0x02 "get last 0x21 reply" exists on BT [DN-BT], but
neither SDL nor hid-nintendo uses it. **Reply-from-cache is needed** for `80 xx` (always) and
recommended for 0x02 and SPI reads (latency).

BT-side init the service should run itself at connect, mirroring hid-nintendo [HN] with ≥ 60 ms
spacing, each step waiting for its 0x21 reply:
1. 0x02 device info.
2. SPI reads (cache).
3. 0x03 0x30.
4. 0x40 0x01.
5. 0x48 0x01.
6. 0x30 player LED (e.g. 0x01).
7. Optionally 0x38 home LED.

---

## 5. How Windows, Steam and games use it

- **Windows:** no Nintendo driver. Generic HID only. BT Pro and Joy-Con appear as DirectInput
  devices via the 0x3F descriptor (basic buttons/axes). Wired Pro or USB presentation: the
  descriptor axes don't match the data (§3.1), so it is not usefully a DirectInput device without
  Steam/SDL (**UNCONFIRMED**). No XInput.
- **Steam Input:** native support for Pro Controller (USB and BT), Joy-Cons (BT, combinable) and
  NSO pads. It supports gyro, rumble, player LEDs and the HOME LED, and exposes them to games as
  XInput/virtual pads.
- **SDL (games):** HIDAPI Switch driver over USB and BT on Windows. Gyro, accel, rumble, player
  LED and home LED are supported over both [SDL-SW]. Differences: USB needs the `80` handshake;
  BT uses the 0x02 subcommand for identity; the BT default report mode is kept unless enhanced
  reports are enabled. SDL's Bluetooth Joy-Con timeout is 3000 ms without input [SDL-SW].
- **Linux (reference only):** hid-nintendo handles Pro, Joy-Con, NSO over BT and USB, and the
  grip [HN]. joycond combines Joy-Cons in userspace.

---

## 6. NSO (Switch 1) controllers: differences

- **NES (L/R):** Joy-Con-shaped, PIDs 2006/2007, types 0x09/0x0A. No sticks, IMU or rumble.
  BT only (**UNCONFIRMED** whether there is any USB data link).
- **SNES (0x2017, type 0x0B):** no sticks, IMU or rumble.
- **N64 (0x2019, type 0x0C):** one stick, C-buttons in the right-stick/face bits (mapping per
  SDL). Has rumble; SDL notes an 8BitDo 64 neutral-rumble quirk (`00 00 01 40`). No IMU.
- **Genesis (0x201E USB / 0x2017 BT, type 0x0D):** 6-button. No sticks, IMU or rumble.
- SDL skips IMU calibration for these types and uses "always uses labels" button naming.
  hid-nintendo identifies them by type byte. All share the Switch subcommand protocol.
  Present SNES/N64/Genesis with their own USB PIDs. Wired behaviour of these pads (whether they
  answer `80 xx` like a Pro) is **UNCONFIRMED**. As a fallback, present them as a Pro `2009` with
  the true type byte.

## 7. Third-party Switch-compatible pads

- **8BitDo** in Switch mode: present over BT as "Pro Controller" `057E:2009`. Over USB in Switch
  mode they enumerate as `057E:2009` too, and in X/D-input modes as `2DC8:xxxx` [SDL-IDS]. Common
  quirks: incomplete or garbage SPI calibration, IMU and rumble only on some models, different
  neutral rumble (8BitDo 64) [SDL-SW]. **UNCONFIRMED** per model.
- **PowerA / PDP / HORI licensed pads:** wireless ones report device type 0x06 "licensed Pro"
  [HN]. hid-nintendo skips calibration and tolerates IMU/rumble enable failure; HORI swaps the X/Y
  bits [HN]. SDL special-cases "HORI Wireless Switch Pad" (`0F0D:00F6`) and the PDP RealMz Wireless
  (`0E6F:018C`, no IMU) [SDL-SW][SDL-IDS]. Many wired PowerA/HORI Switch pads are plain HID
  gamepads (e.g. `20D6:xxxx`), not the Pro protocol, and are best treated as generic HID.
- Rule for Roam BT: identify the Switch protocol by trying 0x02 device info after connect. If it
  answers, use the Switch family profile with the reported type. If not, fall back to generic HID.

## 8. Wii U Pro Controller and Wii Remote (brief)

- Classic BT, VID 057E. Wii Remote `0x0306` (RVL-CNT-01), Wii Remote Plus / Wii U Pro `0x0330`
  [SDL-IDS]. Name for the Wii U Pro is "Nintendo RVL-CNT-01-UC" (**UNCONFIRMED** from sources read).
- Pairing is legacy PIN pairing with a **binary 6-byte PIN**: the host's BD_ADDR reversed when
  pairing via the sync button (permanent), or the remote's own BD_ADDR reversed for 1+2 temporary
  connections. BTstack can answer PIN requests with binary data (`gap_pin_code_response_binary`).
  Exact API **UNCONFIRMED**. Reconnection: the remote pages the host after sync-button pairing.
  Standard HID L2CAP channels.
- Protocol: the HID descriptor is generic vendor. The real protocol (report 0x12 sets the data
  reporting mode, 0x15 status request, 0x17 memory read, extension init by writing 0x55 to 0xA400F0
  and 0x00 to 0xA400FB, extension and Motion Plus decoding) is Wiimote-specific. SDL has a HIDAPI
  Wii driver (`SDL_hidapi_wii.c`); Dolphin and the Linux hid-wiimote driver are other references.
  **UNCONFIRMED** detail.
- No wired USB form exists, so there is no family profile. Support means the node handles PIN
  pairing and the service either (a) presents the BT HID descriptor as-is so SDL's Wii driver
  might drive it (SDL's Wii driver runs over a raw HID device; would it accept a USB-bus device
  with PID 0x0306? **UNCONFIRMED**), or (b) translates to Xbox 360. Low priority.

---

## 9. Switch 2 controllers (Joy-Con 2, Pro Controller 2, NSO GameCube)

### 9.1 Identity [NDR-DESC][NDR-BT][SDL-IDS]

| Device | BT | Advertised VID:PID (manufacturer data) | USB VID:PID | USB report IDs (in / out) |
|---|---|---|---|---|
| Joy-Con 2 (R) | **BLE** | 057E:2066 | 057E:2066 | 0x08 (+0x05) / 0x01 |
| Joy-Con 2 (L) | BLE | 057E:2067 | 057E:2067 | 0x07 (+0x05) / 0x01 |
| Joy-Con 2 pair (SDL-internal) | n/a | n/a | 057E:2068 | |
| Pro Controller 2 | BLE | 057E:2069 | 057E:2069 | 0x09 (+0x05) / 0x02 |
| NSO GameCube (Switch 2) | BLE | 057E:2073 | 057E:2073 | 0x0A (+0x05) / 0x03 |
| Safe-mode (firmware recovery) | n/a | | 2070 / 2071 / 2072 / 2074 | vendor bulk only |

### 9.2 BLE side (ndeadly/switch2_controller_research [NDR-BT])

- **Not HOGP.** Proprietary GATT service. **SMP pairing is not supported: attempting it makes the
  controller disconnect.** Connect unencrypted, without bonding.
  → **BTstack `hids_client` will not work. New node firmware is needed**: a plain GATT client
  using BTstack `gatt_client` (discover service/characteristics, write CCCDs, write without
  response, receive notifications). The node must not initiate SMP for these devices.
- Advertising: ADV_IND with manufacturer data. Company ID 0x0553 (Nintendo), then `01 00 03`,
  then VID 0x057E LE at offset 5, PID LE at 7, `00 01`, a wake flag (0x81) at 0x0B, the bonded host
  address (reversed; zeros when unpaired) at 0x0C, and 0x0F at 0x12. Discovery should identify
  by company ID + VID/PID.
- Main service `ab7de9be-89fe-49ad-828f-118f09df7fd0` (handles 0x0008-0x002A). Key characteristics
  (handles as observed; UUIDs abbreviated in the source table, so take the full 128-bit UUIDs from
  the repo file):
  - 0x000A notify: input report 0x05 (common, all devices). CCCD 0x000B.
  - 0x000E notify: device-specific input (0x07 / 0x08 / 0x09 / 0x0A).
  - 0x0012 write-no-rsp: vibration output (0x01 / 0x02 / 0x03 format).
  - 0x0014 write-no-rsp: **command channel** (8-byte header + data).
  - 0x0016 write-no-rsp: HD rumble + command combined.
  - 0x0018: large/chunked command (firmware update). **Never use.**
  - 0x001A notify: command response. CCCD 0x001B.
  - 0x001E notify: extended command response, prefixed with `00` bytes.
  - Pro 2 only: 0x002C/0x002E headset audio.
- Connection: the console uses a vendor HCI command for a **5 ms** interval (below the 7.5 ms spec
  minimum). The controller never requests parameter updates. The Pico (as central) should request
  7.5 ms. MTU is not documented. Reports are about 63 bytes, so an ATT MTU of at least 66 is
  needed for whole notifications (**UNCONFIRMED**; BTstack must do an MTU exchange).
- **Proprietary pairing** (command 0x15) is optional for PC use. It is needed for the controller to
  reconnect/wake to the host [NDR-BT][NDR-CMD]:
  1. 0x15/0x01: exchange addresses. The host sends its address(es); the controller returns its own.
  2. 0x15/0x04: the host sends a 16-byte key A1. The controller returns its fixed key
     B1 = `5CF6EE792CDF05E1BA2B6325C41A5F10`. LTK = A1 XOR B1.
  3. 0x15/0x02: the host sends challenge A2. The controller returns AES-128-ECB(LTK, A2), with
     byte reversal.
  4. 0x15/0x03: commit to flash 0x1FA000.

  How the LTK is then used for link encryption on reconnect (standard LL encryption with that LTK?)
  is **UNCONFIRMED**. Roam BT could skip pairing and require the user to press sync for each
  connect; reconnection-on-button-press is then not available.
- Windows' own BT stack gives a 60 ms interval (about 16 Hz), so native Windows BLE is poor. This
  is why Steam/SDL have no BT support yet. Roam BT's Pico host avoids this.

### 9.3 Command protocol (same over USB bulk and BLE) [NDR-CMD][SDL-SW2]

Header: byte 0 command, byte 1 0x91 (request) / 0x01 (response), byte 2 transport (0x00 USB,
0x01 BLE), byte 3 subcommand, byte 4 unknown, byte 5 data length (request) or ACK (response),
bytes 6-7 zero, then data.

| Cmd/Sub | Purpose |
|---|---|
| 0x02/0x01 | read 0x40-byte flash block. Data: 4 zero bytes + u32 LE address |
| 0x02/0x04 | read up to 0x50 (USB) / 0x4F (BLE) bytes |
| 0x02/0x02, 0x02/0x03, 0x02/0x05 | flash write/erase. **Never forward** |
| 0x03/0x0A | select input report ID (0x05 common, 0x07-0x0A device-specific) |
| 0x03/0x0D | USB init (required before USB reports). Data: `01 00` + host address |
| 0x03/0x03 | enable USB HID reports |
| 0x03/0x07, 0x09, 0x08 | send / store / clear pairing info |
| 0x07/0x01 | first command in init (unknown) |
| 0x08/0x02 | charging-grip GL/GR enable |
| 0x09/0x07 | player LED pattern (bits 0-3) |
| 0x0A/0x02, 0x0A/0x08 | play vibration sample / send vibration data |
| 0x0B/0x03, 0x0B/0x04 | battery mV / charge status |
| 0x0C/0x02 then 0x0C/0x04 | set feature mask, then enable. Flags: 0x01 buttons, 0x02 sticks, 0x04 IMU, 0x10 mouse (Joy-Con), 0x20 rumble, 0x80 magnetometer |
| 0x0D/* | firmware update. **Never forward** |
| 0x10 | firmware version |
| 0x15/* | BLE pairing (above) |

SDL's USB init order [SDL-SW2]:
1. 07/01
2. 0C/02 mask 0x27
3. 11/01
4. 0A/08 (rumble data)
5. 0C/04 0x27
6. 01/0C
7. 01/01
8. 08/02 01
9. 03/0A select report
10. 03/0D start
11. flash reads 0x13000 (serial), 0x13040 (gyro bias floats), 0x13080 (+0x28 = left stick factory calibration), 0x130C0 (+0x28 = right), 0x13100 (accel bias), 0x13140 (GC trigger zero), 0x1FC040/0x1FC080 (user stick calibration with magic B2 A1)
12. player LED 09/07

ndeadly's memory map gives colours at 0x13019-0x13024, factory stick calibration at 0x130A8 /
0x130E8, user stick calibration at 0x1FC040 / **0x1FC060**, and user IMU calibration at 0x1FC000
[NDR-MEM]. SDL reads the right user stick calibration at 0x1FC080, so **the sources disagree**;
check on hardware.

### 9.4 Input report formats [NDR-HID]

Over BLE the report ID byte is absent (the characteristic identifies the report). Over USB the
interrupt-IN data starts with the report ID (**UNCONFIRMED** in [NDR-HID], but implied by the HID
descriptor having report IDs).

- **0x05 (common, 63 B):** u32 counter. Buttons in 4 bytes (byte 0: Y, X, B, A, SR(R), SL(R), R, ZR
  from bit 0; byte 1: Minus, Plus, RS, LS, Home, Capture, C; byte 2: Down, Up, Right, Left, SR(L),
  SL(L), L, ZL; byte 3: GR, GL, headset). Left stick 0x0A and right stick 0x0D, 12-bit packed as in
  Switch 1. Mouse 0x10 (Joy-Con). Magnetometer 0x19. Battery mV 0x1F. Charge 0x21. Motion at 0x2A:
  u32 µs timestamp, int16 temperature, accel XYZ (±8 G, 8/32767 G per LSB), gyro XYZ (±2000 dps).
  GC triggers 0x3C/0x3D.
  **Report 0x05 has a documented IMU layout and is the best one for Roam BT to request.**
- **0x07 / 0x08 / 0x09 / 0x0A:** u8 counter, power byte (bit 0 external, bit 1 charging, bits 2-5
  level 0-9), 2-3 bytes buttons, 12-bit sticks at 0x05/0x08, then a motion length byte and a
  motion blob. GC triggers are at 0x0C/0x0D in 0x0A. SDL (USB) selects these device-specific
  reports and decodes motion length **30** as a packed quaternion plus int32 accel. Gyro is
  derived from quaternion deltas. SDL says motion length **40 "is only sent over Bluetooth"** and
  does not decode it [SDL-SW2]. So over BLE, the device-specific reports' motion is undocumented.
  **Use report 0x05 over BLE** (see §13).
- Output: Joy-Con 2 0x01 (16 bytes LRA HD rumble), Pro 2 0x02 (2 × 16 bytes), GC 0x03 (4 bytes
  motor). The LRA encoding is not fully documented. SDL encodes it from low/high amplitudes with
  default frequencies hi 0x187 / lo 0x112, at a 12 ms interval [SDL-SW2].

### 9.5 Wired USB form to present (exists) [NDR-DESC]

- Device: bcdUSB 2.00, class EF/02/01 (IAD composite), EP0 64, manufacturer "Nintendo",
  serial "00", bMaxPower 500 mA, self-powered 0xC0.
- Products: "Joy-Con 2 (R)", "Joy-Con 2 (L)", "Switch 2 Pro Controller",
  "Nintendo GameCube Controller".
- Interface 0: HID with interrupt IN 0x81 and OUT 0x01, 64 B, bInterval 4. Report descriptor
  0x64 bytes (Joy-Con) or 0x61 (Pro, GC). It describes report 0x05 (63 vendor bytes), the
  device-specific report with real gamepad usages (buttons + 12-bit X/Y(/Rx/Rz)), and the output
  report (63 bytes).
- Interface 1: vendor 0xFF, bulk OUT 0x02 / IN 0x82, 64 B. This is the **command channel** SDL uses
  via libusb.
- Pro 2 has interfaces 2-4 for USB audio (48 kHz stereo isochronous out/in). Omit them in the
  virtual device; **UNCONFIRMED** whether Steam minds.
- Exact descriptor bytes are in the repo's `descriptors.md`. Capture them from there rather than
  re-typing.

**Profile design:** present the wired device (interfaces 0 and 1). The service maps:
- Bulk OUT command → BLE write to 0x0014, with header byte 2 changed 0x00 → 0x01.
- BLE 0x001A response → bulk IN, with byte 2 changed back.
- Interrupt IN ← BLE input notifications, with the report ID byte prepended.
- Interrupt OUT (rumble 0x01/0x02/0x03) → BLE 0x0012, with the report ID replaced by 0x00.

Answer locally:
- 03/0D "USB init" and 03/03 "enable USB HID": no BLE meaning. Reply as a real device would, from
  an observed response or a generic ACK; exact response bytes are **UNCONFIRMED**.
- Flash reads of cached factory data (serial, colours, calibration): the BLE read maximum is 0x4F
  bytes and USB's is 0x50, so a 0x50-byte USB read can't be forwarded 1:1. Answer it from cache or
  split it.
- Drop: flash write/erase, firmware update (0x0D, bulk 0x0018), pairing commands from the PC.

**Windows binding risk:** SDL's Switch 2 driver opens interface 1 through **libusb** [SDL-SW2].
On Windows that requires WinUSB bound to interface 1. How a real Switch 2 Pro gets that (MS OS 2.0
descriptors? Steam's own driver?) is **UNCONFIRMED**. The virtual device could add an MS OS 2.0
descriptor set for WinUSB compatible ID on interface 1. Test with Steam first.

Fallback if the Switch 2 wired presentation fails: present as Xbox 360 (buttons, sticks, triggers,
basic rumble; loses gyro), or as a Switch 1 Pro `2009` (keeps gyro in Steam/SDL; needs
Switch 2 → Switch 1 report conversion and rumble re-encoding). The Pro option is attractive
because the Switch 1 path is mature.

### 9.6 Who supports Switch 2 controllers (as of research date)

| Project | Transport | Status |
|---|---|---|
| SDL3 `SDL_hidapi_switch2.c` (Valve-contributed, zlib) | **USB only**. `InitBluetooth` returns "not supported over Bluetooth" (FIXME) | Pro 2, Joy-Con 2 L/R, GC: inputs, sticks with calibration, gyro/accel, rumble, player LEDs [SDL-SW2] |
| Steam client | USB | Pro 2 and GC from the Nov 2025 beta. No BT for Pro 2 per PC Gamer. Joy-Con 2 **UNCONFIRMED** [TR][TPU][PCG] |
| Linux 7.4 `hid-nintendo` + `hid-nintendo-switch2-usb` (Vicki Pfau / Valve) | USB only | BT pending: needs non-standard pairing and BlueZ work [PHX][HWB] |
| ndeadly/switch2_controller_research | docs: BLE + USB | the reference for protocol, GATT, pairing, memory [NDR-*] |
| bitaxislabs nintendo-switch-2-controllers-for-web | WebBluetooth (BLE) | pairing, calibration, inputs, motion (per search summary; site unreachable when fetched) **UNCONFIRMED** |
| AlexmChadwick/Switch-2-Controller-Helper | macOS BLE → virtual HID | motion/rumble incomplete per author |
| espp `switch2_pro` (ESP32) | BLE peripheral emulating a Pro 2 to a Switch 2 | the opposite direction, but confirms GATT/pairing details |

No mainstream PC-side BLE host implementation exists yet. Roam BT would be among the first, so
expect to work from ndeadly's docs and SDL's USB driver as the report/command reference.

---

## 10. Risks and unknowns

1. **Switch 2 needs new node firmware** (non-HOGP GATT client; must suppress SMP). This is the
   largest single item.
2. Switch 2 USB presentation depends on **WinUSB binding of the vendor bulk interface** for
   SDL/Steam on Windows. **UNCONFIRMED.**
3. Switch 2 reconnection without proprietary pairing; LTK use for link encryption. **UNCONFIRMED.**
4. Switch 2 device-specific motion format and LRA rumble encoding are only in SDL source (not
   read fully here). Report 0x05's IMU format is documented.
5. Switch 1 **latency vs SDL's 100 ms reply window**: forwarded subcommands go node → BT (≥ 60 ms
   spacing) → node → USB → service. Mitigate with local ACKs and the SPI cache.
6. Steam's exact Switch 1 connect sequence and which SPI regions it reads (colours? serial?).
   **UNCONFIRMED.** The cache should cover 0x6000-0x60A9 and 0x8010-0x803F to be safe, and forward
   misses.
7. Joy-Con as virtual USB `2006`/`2007`: whether Steam accepts this and combines the pair.
   **UNCONFIRMED.** The charging grip `200E` multiplexing is undocumented in the sources read.
8. BTstack-specific Switch 1 issues (SET_PROTOCOL, incoming reconnection, sniff mode).
   **UNCONFIRMED**. Needs a test with the owner's controller.
9. NFC (0x31 / MCU) and IR camera: large reports don't fit a 64-byte USB presentation. Treat as
   out of scope.
10. Third-party pads: calibration and IMU quirks vary per model.
11. The wired Pro HID descriptor bytes come from one community capture (bcdDevice varies by
    firmware).

---

## 11. Sources

Links point at `main`/`master` branches, not commit permalinks (commit hashes were not
retrievable in this session). Pin them when implementing.

| Tag | Source | Used for |
|---|---|---|
| DN-BT | dekuNukem/Nintendo_Switch_Reverse_Engineering, `bluetooth_hid_notes.md`: https://github.com/dekuNukem/Nintendo_Switch_Reverse_Engineering/blob/master/bluetooth_hid_notes.md | output 0x01/0x10 layout, input 0x21/0x30/0x3F layout, IMU frames, feature reports |
| DN-SUB | same repo, `bluetooth_hid_subcommands_notes.md`: https://github.com/dekuNukem/Nintendo_Switch_Reverse_Engineering/blob/master/bluetooth_hid_subcommands_notes.md | subcommand list, 0x02 reply, ACK bytes, LEDs, IMU sensitivity |
| DN-SPI | same repo, `spi_flash_notes.md`: https://github.com/dekuNukem/Nintendo_Switch_Reverse_Engineering/blob/master/spi_flash_notes.md | SPI addresses, calibration layout, pairing region |
| DN-USB | same repo, `USB-HID-Notes.md`: https://github.com/dekuNukem/Nintendo_Switch_Reverse_Engineering/blob/master/USB-HID-Notes.md | 0x80 commands and 0x81 replies |
| HN | Linux `drivers/hid/hid-nintendo.c`: https://github.com/torvalds/linux/blob/master/drivers/hid/hid-nintendo.c | init order, rate limiting (60 ms BT / 20 ms USB), type bytes incl. NSO, Genesis BT PID quirk, licensed-Pro/HORI quirks, IMU timing |
| MC-HD | MissionControl `mc_mitm/source/controllers/switch_hd_rumble_types.hpp`, `switch_hd_rumble_decoder.cpp` (GPL-2.0, facts only): https://github.com/ndeadly/MissionControl | the packings of HD rumble and their steps |
| SDL-SW | SDL `src/joystick/hidapi/SDL_hidapi_switch.c`: https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_switch.c | enum values, reply matching, BTrySetupUSB, open order, SPI offsets, retries/timeouts |
| SDL-SW2 | SDL `src/joystick/hidapi/SDL_hidapi_switch2.c`: https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_switch2.c | Switch 2 USB init, flash addresses, LED, rumble constants, BT stub |
| SDL-IDS | SDL `src/joystick/usb_ids.h`: https://github.com/libsdl-org/SDL/blob/main/src/joystick/usb_ids.h | all VID/PIDs |
| TK-DESC | ToadKing gist, Switch Pro USB descriptors: https://gist.github.com/ToadKing/b883a8ccfa26adcc6ba9905e75aeb4f2 | wired Pro device/config/HID descriptors and report descriptor bytes |
| NDR-BT | ndeadly/switch2_controller_research `bluetooth_interface.md`: https://github.com/ndeadly/switch2_controller_research/blob/master/bluetooth_interface.md | Switch 2 advertising, GATT table, pairing, connection interval |
| NDR-CMD | same repo, `commands.md`: https://github.com/ndeadly/switch2_controller_research/blob/master/commands.md | Switch 2 command header and IDs |
| NDR-HID | same repo, `hid_reports.md`: https://github.com/ndeadly/switch2_controller_research/blob/master/hid_reports.md | Switch 2 report layouts |
| NDR-DESC | same repo, `descriptors.md`: https://github.com/ndeadly/switch2_controller_research/blob/master/descriptors.md | Switch 2 USB descriptors and PIDs |
| NDR-MEM | same repo, `memory_layout.md`: https://github.com/ndeadly/switch2_controller_research/blob/master/memory_layout.md | Switch 2 flash map |
| PHX | Phoronix, "Linux 7.4 Introduces New Driver For The Nintendo Switch 2 Controllers": https://phoronix.com/news/Linux-7.4-HID | Linux USB-only Switch 2 driver |
| HWB | Hardware Busters, "Linux 7.4 gets a Switch 2 controller driver ... Bluetooth isn't in it yet": https://hwbusters.com/news/linux-7-4-gets-a-switch-2-controller-driver-written-for-valve-but-bluetooth-isnt-in-it-yet/ | BT pending |
| TR / TPU / PCG | TechRadar https://www.techradar.com/gaming/the-nintendo-switch-2-pro-controller-is-now-supported-on-steam ; TechPowerUp https://www.techpowerup.com/343378/steam-client-beta-updated-with-support-for-nintendo-switch-2-pro-controller ; PC Gamer https://www.pcgamer.com/how-to-use-a-nintendo-switch-pro-controller-on-pc | Steam Switch 2 support (USB, no BT for Pro 2) |
| Other S2 | AlexmChadwick/Switch-2-Controller-Helper https://github.com/AlexmChadwick/Switch-2-Controller-Helper ; espp switch2_pro https://components.espressif.com/components/espp/switch2_pro ; bitaxislabs blog https://bit-axis-labs.pages.dev/blog/switch-2-ble-controllers.html (unreachable on fetch) | ecosystem status |
| ARCH-1 / ARCH-2 / KBZ | Arch forum https://bbs.archlinux.org/viewtopic.php?id=284149 ; Arch bug https://bugs.archlinux.org/task/75589 ; kernel bugzilla https://bugzilla.kernel.org/show_bug.cgi?id=216218 | Switch Pro BT reconnection and disconnect reports on Linux |

Not consulted in this pass (worth reading during implementation): GP2040-CE Switch Pro mode
(device-side Pro emulation, useful for the virtual-device side), BlueRetro (ESP32 BT host with
Switch support), joycond (Joy-Con combining), Dolphin / hid-wiimote (Wii), and the remainder of
`SDL_hidapi_switch.c` and `SDL_hidapi_switch2.c` past what WebFetch returned (the 0x30 handler,
combine-hint name, and Switch 2 rumble and motion encoding).

---

## 12. Deep dive: original Joy-Con (L) + (R) as a pair (owner has these)

### 12.1 How SDL handles two Joy-Cons [SDL-HJ][SDL-SW]

- `HIDAPI_CreateCombinedJoyCons()` in `SDL_hidapijoystick.c` runs on every device-list update.
  When at least one left candidate and one right candidate exist that are unparented and not
  broken, it creates a **virtual combined device**:
  - path `"nintendo_joycons_combined"`, VID 057E;
  - PID `USB_PRODUCT_NINTENDO_SWITCH_JOYCON_PAIR` (0x2008), or `..._SWITCH2_JOYCON_PAIR` (0x2068)
    if the left one is a Joy-Con 2;
  - name "Switch Joy-Con (L/R)", driver `DriverCombined`.
- Left candidate: VID/PID is Joy-Con L, *or* a charging grip whose name contains "(L)". Right
  candidate: the same with "(R)".
- Controlled by hint `SDL_HINT_JOYSTICK_HIDAPI_COMBINE_JOY_CONS`, **default true** (confirmed).
- **Bus type is not a condition.** USB and Bluetooth Joy-Cons both combine. The combined device
  is marked Bluetooth if either child is.
- A lone Joy-Con stays its own "mini" sideways gamepad: SL/SR become shoulders, and the stick is
  rotated. `SDL_HINT_JOYSTICK_HIDAPI_VERTICAL_JOY_CONS` (default false) makes single Joy-Cons
  behave as half of an upright pair.
- In the combined device, each child keeps its own sensors: SDL exposes `GYRO_L`/`ACCEL_L` from
  the left and `GYRO_R`/`ACCEL_R` from the right, and the main GYRO/ACCEL from the right.
  Battery is the minimum of the two [SDL-SW].
- If a BT child stops sending input for 3000 ms, it is marked broken and the pair is rebuilt
  later [SDL-SW].
- Combined handling is chosen per child by `device->parent`. Each child is still driven by the
  normal Switch driver with its own init (§2.3), rumble and LEDs. SDL assigns player LEDs per
  child.

### 12.2 How Steam handles two Joy-Cons

- Steam (since the Aug 2022 beta, now stable) supports Joy-Cons **individually as mini gamepads,
  or combined into a pair** [PCG-JC][GR-JC]. Joy-Cons have no USB, so this is Bluetooth only.
- The exact combine gesture and UI are **UNCONFIRMED** from sources. Recollection: Steam shows a
  prompt and combines when you press a shoulder button (L/ZL on the left, R/ZR on the right) on
  both. joycond on Linux uses "press a trigger on both" [JOYCOND].
- Steam's handling is closed source but derives from the same Valve code as SDL's driver.
  Whether Steam accepts a Joy-Con PID on a **USB** device is **UNCONFIRMED**. SDL accepts it.
- To games, Steam exposes a combined pair as one virtual XInput or Steam Input controller, with
  gyro available to Steam Input.

### 12.3 What Roam BT should present

| Option | Virtual USB device(s) | Pros | Cons |
|---|---|---|---|
| **A (recommended default): merged Pro Controller** | one `057E:2009` Pro (§3.1). The service merges both Joy-Cons. | Works with Steam, SDL and anything that supports a wired Pro. One controller slot. Rumble maps naturally (Pro rumble bytes 2-5 → JC L, bytes 6-9 → JC R). | Loses SL/SR (unless mapped elsewhere) and the second gyro. Pro gyro comes from one Joy-Con (pick the right; SDL also uses the right for its main sensor). The service must merge calibration and SPI answers. |
| B: two separate virtual Joy-Cons | `057E:2006` and `057E:2007`, each a full Switch USB device (§3.2 handshake with type 1 / 2) | SDL auto-combines (any bus), with dual gyro and SL/SR, and can split. Closest to native. | Steam acceptance of USB Joy-Con PIDs is **UNCONFIRMED**. Two USB/IP devices. |
| C: virtual charging grip `057E:200E` | one device | how a real wired pair looks | The grip's descriptors and multiplexing are not documented in the sources read. **Not recommended.** |

**Option A details (service-side merge):**
- Device info / `80 01` status: type **0x03** (Pro). MAC: use the right Joy-Con's BD_ADDR (any
  stable address works; SDL builds the serial from it).
- Input 0x30, built every time *either* Joy-Con sends 0x30 (about 15 ms each), from the latest
  state of both:
  - byte 1 timer: own counter;
  - byte 2: min battery of both, connection nibble 0x0 (Pro) with bit 0 set;
  - byte 3 (right buttons): from JC R byte 3, with SR/SL bits cleared or optionally mapped;
  - byte 4 (shared): Minus and Capture and L-stick from JC L, Plus and Home and R-stick from JC R;
  - byte 5 (left buttons): from JC L byte 5, with SR/SL cleared;
  - bytes 6-8: JC L left stick; bytes 9-11: JC R right stick (raw 12-bit; calibration is served
    to the host);
  - bytes 13-48: IMU frames from the chosen Joy-Con, axis-converted to Pro orientation
    (hid-nintendo negates Y and Z for the right Joy-Con to match the left/Pro frame [HN];
    **UNCONFIRMED** exact mapping, so verify on hardware).
- SPI reads served from cache:
  - 0x603D-0x6045 (left stick factory calibration) from **JC L**;
  - 0x6046-0x604E (right stick factory calibration) from **JC R**;
  - 0x8010 user left from JC L; 0x801B user right from JC R;
  - 0x6020 / 0x8026 IMU calibration from the IMU-source Joy-Con;
  - 0x6050+ colours: body/buttons from JC R, left grip = JC L body, right grip = JC R body;
  - 0x6012 → 0x03; 0x6000 serial from JC R; 0x6086/0x6098 stick parameters from the matching
    side.
- Output: Pro rumble left half (bytes 2-5) → JC L as `xx xx xx xx` in *both* halves of its own
  0x10 report. Right half (6-9) → JC R likewise. Which half a single Joy-Con actually reads is
  **UNCONFIRMED**, so filling both is safe.
- Player LEDs (0x30) → send the same pattern to both. HOME LED (0x38) → JC R only (JC L has no
  HOME LED).
- IMU enable (0x40), sensitivity (0x41) and vibration enable (0x48) → both.

**Option B details:**
- Each virtual device answers `80 01` with type 0x01 / 0x02 and its own MAC.
- It forwards per §3.3. Descriptor strings: "Joy-Con (L)" / "Joy-Con (R)". SDL's charging-grip
  check looks for "(L)"/"(R)" only for the grip PID, so the strings are cosmetic here.
- SDL then creates the 0x2008 combined device itself.

### 12.4 Full Joy-Con BT init sequence (service-driven, at node connect)

Merged from hid-nintendo [HN] and SDL [SDL-SW]. Every step is an output 0x01 (neutral rumble
`00 01 40 40 00 01 40 40` + subcommand). Wait for the matching 0x21 (subcommand ID echo, ACK bit
0x80; SPI also echoes address and length). Keep at least 60 ms between sends. Send just after an
input report arrives. Retry up to 5 times.

| # | Subcommand | Args | Why |
|---|---|---|---|
| 1 | 0x02 device info | none | type (1 = L, 2 = R, 9/10 = NES), firmware, BD_ADDR, colour flag |
| 2 | 0x08 shipment mode | 0x00 | what a Switch sends. Optional |
| 3 | 0x10 SPI read | 0x6000, len 0x10 | serial |
| 4 | 0x10 | 0x6012, 1 | type cross-check |
| 5 | 0x10 | 0x6020, 0x18 | factory IMU calibration |
| 6 | 0x10 | 0x603D, 0x12 | factory stick calibration (both blocks; the absent stick reads as FF or garbage) |
| 7 | 0x10 | 0x6050, 0x0D | colours (+ grip) |
| 8 | 0x10 | 0x6080, 0x18 and 0x6098, 0x12 | IMU horizontal offsets, stick parameters |
| 9 | 0x10 | 0x8010, 0x16 | user stick calibration (magic B2 A1) |
| 10 | 0x10 | 0x8026, 0x1A | user IMU calibration (magic B2 A1) |
| 11 | 0x03 input mode | 0x30 | full reports (BT default is 0x3F) |
| 12 | 0x40 IMU | 0x01 | |
| 13 | 0x41 IMU sensitivity | 03 00 01 01 (defaults) | optional |
| 14 | 0x48 vibration | 0x01 | |
| 15 | 0x30 player lights | e.g. 0x01 | stops the pairing blink. Later the host sets it |
| 16 | 0x38 HOME light | (JC R only) | optional |

Rule: SPI reads of max 0x1D bytes per request. Split 0x24+ reads.

Joy-Con-specific notes:
- The 0x30 period is about 15 ms on BT for Joy-Cons, and about 8 ms for the Pro [HN].
- Single Joy-Con 0x3F simple mode is sideways (hat plus SL/SR) [DN-BT]. Avoid it by setting 0x30.
- A Joy-Con L has no HOME LED or NFC/IR. A Joy-Con R has NFC/IR (MCU, report 0x31) and a HOME LED.
- NES controllers present as Joy-Con PIDs with types 9/10, no stick or IMU. Skip IMU steps 5,
  10, 12 and 13 when the type is not 1/2/3.

### 12.5 Switch 1 HD rumble format (4 bytes per actuator) [DN-RUM][HN][SDL-SW]

Each actuator is driven by a **high band** (HF, about 82-1252 Hz) and a **low band** (LF, about
41-626 Hz), each with frequency and amplitude:

| Byte | Content |
|---|---|
| 0 | HF frequency code, low 8 bits |
| 1 | bit 0: HF frequency code bit 8; bits 1-7: HF amplitude code |
| 2 | bits 0-6: LF frequency code; bit 7: LF amplitude code bit 0 (the 0x80 "high byte" of the LF amp value) |
| 3 | LF amplitude code, remaining 8 bits |

Encoding [DN-RUM]:
- `enc_f = round(32 × log2(f / 10))`.
- HF code = (enc_f − 0x60) × 4, giving 0x004-0x1FC. LF code = enc_f − 0x40, giving 0x01-0x7F.
- Amplitude: for a > 0.23, enc_a = round(32 × log2(8.7a)); for 0.12 < a ≤ 0.23,
  enc_a = round(16 × log2(17a)). The HF amp byte is 2 × enc_a; the LF amp value is
  enc_a / 2 + 0x40 (a 9-bit quantity split across byte 2 bit 7 and byte 3).
- Low amplitudes use a lookup table. hid-nintendo and SDL both use 101-entry or larger tables.

Other facts:
- Neutral (silent) is `00 01 40 40`.
- Amplitudes above about 1.0 (HF amp byte 0xC8 / LF 0x72) risk damaging the LRA [DN-RUM].
- Defaults when converting XInput-style rumble: hid-nintendo uses LF 160 Hz / HF 320 Hz [HN];
  SDL uses its own default codes [SDL-SW]. Send at most every about 15-50 ms (SDL 30 ms,
  hid-nintendo 50 ms). After stopping, send several zero-amplitude packets (hid-nintendo sends 5).
- **For Roam BT (Option A or B) no encoding is needed.** Hosts send already-encoded bytes. Pass
  them through per actuator half.

---

## 13. Deep dive: Joy-Con 2 (L) + (R) over BLE with a non-Switch host (owner has these)

### 13.1 Pairing / connecting

- **No standard pairing.** Connect as a GATT central without encryption. SMP pairing attempts
  make the controller disconnect [NDR-BT]. PC projects (joycon2cpp on Windows; ndeadly's Python
  script with bleak) simply connect and use GATT with no bonding [JC2CPP][NDR-PY].
- Put the Joy-Con 2 in pairing mode with the sync button. It advertises ADV_IND with manufacturer
  data, company 0x0553. Filter on VID 0x057E plus PID 0x2066 (R) / 0x2067 (L), and (as ndeadly's
  script does) the flag byte at offset 0x0B == 0 [NDR-BT][NDR-PY].
- Proprietary pairing (command 0x15, §9.2) is only needed for the controller to **remember and
  wake/reconnect** to the host. Without it, the user presses sync to reconnect each time
  (**UNCONFIRMED** whether an unpaired Joy-Con 2 reconnects to a non-console host by itself after
  a button press; probably not).
- If Roam BT implements 0x15 pairing, the node must later handle reconnection: the controller
  sends a "reconnection" advert containing the stored host address. Whether the link is then
  encrypted with the LTK via standard LL encryption (and BTstack would need that LTK injected
  into its LE device DB) is **UNCONFIRMED**.
- joycon2cpp warns that repeated quick pairing attempts trigger a controller cooldown of several
  minutes [JC2CPP].
- Connection parameters: request 7.5 ms intervals (the console uses 5 ms through a vendor HCI
  command [NDR-BT]). Windows tools ask for "ThroughputOptimized" [JC2CPP][NDR-PY].
- MTU: input notifications are about 63-64 bytes. BTstack's default ATT MTU of 23 truncates
  notifications to 20 bytes, so **the node must do an MTU exchange (≥ 67)**. Windows does this
  automatically, which is why the PC projects never mention it. **UNCONFIRMED** whether the
  Joy-Con 2 accepts a large MTU; expected, since Windows works.

### 13.2 GATT (full UUIDs) [NDR-BT], confirmed by joycon2cpp constants [JC2CPP]

Use by UUID (discover), not by fixed handle. Handles shown are as observed.

| Role | UUID | Handle | Props |
|---|---|---|---|
| Main service | `ab7de9be-89fe-49ad-828f-118f09df7fd0` | 0x0008-0x002A | |
| **Input report 0x05 (common)** | `ab7de9be-89fe-49ad-828f-118f09df7fd2` | 0x000A (CCCD 0x000B) | read, notify |
| Input 0x07 (JC2 L) | `cc1bbbb5-7354-4d32-a716-a81cb241a32a` | 0x000E | read, notify |
| Input 0x08 (JC2 R) | `d5a9e01e-2ffc-4cca-b20c-8b67142bf442` | 0x000E | read, notify |
| Vibration out (JC2 L) | `289326cb-a471-485d-a8f4-240c14f18241` | 0x0012 | write w/o response |
| Vibration out (JC2 R) | `fa19b0fb-cd1f-46a7-84a1-bbb09e00c149` | 0x0012 | write w/o response |
| **Command (all)** | `649d4ac9-8eb7-4e6c-af44-1ea54fe5f005` | 0x0014 | write w/o response |
| Vibration + command (JC2 L) | `ce49a830-dced-48ae-931e-c8cf88aadbea` | 0x0016 | write w/o response |
| Vibration + command (JC2 R) | `65a724b3-f1e7-4a61-8078-a342376b27ff` | 0x0016 | write w/o response |
| Large command / firmware (do not use) | `4147423d-fdae-4df7-a4f7-d23e5df59f8d` | 0x0018 | write w/o response |
| **Command response (all)** | `c765a961-d9d8-4d36-a20a-5315b111836a` | 0x001A (CCCD 0x001B) | notify |
| Command response #2 (JC2 L) | `63a3810f-aec7-474b-9010-3d52403cb996` | 0x001E | notify |
| Command response #2 (JC2 R) | `640ca58e-0e88-410c-a7f3-426faf2b690b` | 0x001E | notify |
| Unknown notify (all) | `d3bd69d2-841c-4241-ab15-f86f406d2a80` | 0x0022 | notify |
| Unknown | `ab7de9be-89fe-49ad-828f-118f09df7fde` / `...7fdf` | 0x0026 / 0x002A | notify / write |
| Other service (unknown) | `00c5af5d-1964-4e30-8f51-1956f96bd280` (chars `...d281` read, `...d282` write, `...d283` read) | 0x0001-0x0007 | joycon2cpp writes u16 1 to `...d282` **only for the GameCube controller** ("GAMECUBE_ENABLE") |

Pro 2 / GC have their own UUIDs for the per-device characteristics (§9.2 and [NDR-BT]).

### 13.3 Init sequence that works on PC

Commands use the 8-byte header with **byte 2 = 0x01 (BLE)** (§9.3). joycon2cpp's "official
init" for Joy-Con 2 [JC2CPP], described as mirroring the console, writes each command to the
**vibration + command characteristic (0x0016)**. Each write is prefixed with **17 zero bytes**
(1 report-ID byte + 16 rumble bytes), and commands are spaced 80 ms apart:

| # | Command bytes (header + data) | Meaning (per [NDR-CMD]/[SDL-SW2]) |
|---|---|---|
| 1 | `07 91 01 01 00 00 00 00` | unknown, always first |
| 2 | `02 91 01 04 00 08 00 00 40 7E 00 00 00 30 01 00` | memory read 0x40 bytes @ 0x13000 (serial, colours) |
| 3 | `10 91 01 01 00 00 00 00` | firmware version |
| 4 | `16 91 01 01 00 00 00 00` | unknown |
| 5 | `0A 91 01 02 00 04 00 00 03 00 00 00` | play vibration sample 3 (connect buzz) |
| 6 | `09 91 01 07 00 08 00 00 01 00 00 00 00 00 00 00` | player LED pattern 0b0001 |
| 7 | `0C 91 01 02 00 04 00 00 37 00 00 00` | set feature mask 0x37 (buttons, sticks, IMU, mouse, rumble) |
| 8 | `02 91 01 04 00 08 00 00 40 7E 00 00 80 30 01 00` | read 0x40 @ 0x13080 (factory stick calibration at +0x28; first block) |
| 9 | `02 91 01 04 00 08 00 00 40 7E 00 00 40 C0 1F 00` | read 0x40 @ 0x1FC040 (user stick calibration) |
| 10 | `02 91 01 04 00 08 00 00 10 7E 00 00 40 30 01 00` | read 0x10 @ 0x13040 (gyro bias floats) |
| 11 | `02 91 01 04 00 08 00 00 18 7E 00 00 00 31 01 00` | read 0x18 @ 0x13100 (accel bias floats) |
| 12 | `11 91 01 03 00 00 00 00` | unknown |
| 13 | `02 91 01 04 00 08 00 00 20 7E 00 00 60 30 01 00` | read 0x20 @ 0x13060 (unknown) |
| 14 | `0A 91 01 08 00 14 00 00 01 59 09 00 00 FF FF FF FF 35 00 46 00 00 00 00 00 00 00 00` | vibration config (SDL USB sends `01 FF…FF 35 00 46`) |
| 15 | `11 91 01 01 00 00 00 00` | unknown |
| 16 | `0C 91 01 04 00 04 00 00 37 00 00 00` | **enable features** 0x37 → input notifications populated incl. IMU |

Then enable notifications by writing 0x0001 to the CCCD of input 0x000A (and of the command
response 0x001A, to read replies). joycon2cpp subscribes to `...7fd2` (report 0x05) [JC2CPP].

Notes and disagreements:
- ndeadly's script uses the simpler **0x0014** command characteristic (no prefix) and a shorter
  order [NDR-PY]: read 0x13000, vibration sample, LEDs, feature configure (flags 0xFF), the
  calibration reads (0x13080, 0x130C0, 0x1FC040, 0x13040, 0x13100), pairing data 0x1FA000,
  **enable features 0x03**, firmware version. It then writes `85 00` to a descriptor at
  input-handle+3 (said to set the report rate; **UNCONFIRMED** meaning).
- Feature flags: 0x01 buttons, 0x02 sticks, 0x04 IMU, 0x10 mouse (Joy-Con), 0x20 rumble, 0x80
  magnetometer [NDR-CMD]. 0x37 = all except magnetometer. SDL USB uses 0x27 (no mouse).
- The right stick calibration for a JC2 R is in the second block (0x130C0 + 0x28 = 0x130E8)
  [SDL-SW2][NDR-MEM]. joycon2cpp's JC init reads only 0x13080. For R, also read 0x130C0
  (**UNCONFIRMED** which block a single Joy-Con uses; read both).
- The prefix for 0x0016 writes in joycon2cpp is 17 for Joy-Con, 33 for Pro 2 and **13** for GC.
  ndeadly's layout implies 5 for GC. These sources disagree for GC; the Joy-Con value agrees.
- Command replies arrive on 0x001A (and on 0x001E with leading zeros). Reply header: byte 1 = 0x01
  (response), byte 5 = ACK [NDR-CMD]. Replies to reads carry data from offset 0x10 in SDL's USB
  read [SDL-SW2]. The BLE offset is **UNCONFIRMED**; check on hardware.

### 13.4 Input notification (report 0x05 on `...7fd2`, no report-ID byte)

Agreement between ndeadly [NDR-HID], SDL's unified handler [SDL-SW2] (USB offsets +1 for the
report ID) and joycon2cpp's decoder [JC2CPP]:

| Offset | Size | Field |
|---|---|---|
| 0x00 | 4 | counter / timestamp |
| 0x04 | 4 | buttons. Byte 0x04: Y 0x01, X 0x02, B 0x04, A 0x08, SR(R) 0x10, SL(R) 0x20, R 0x40, ZR 0x80. Byte 0x05: Minus 0x01, Plus 0x02, RS 0x04, LS 0x08, Home 0x10, Capture 0x20, C 0x40. Byte 0x06: Down 0x01, Up 0x02, Right 0x04, Left 0x08, SR(L) 0x10, SL(L) 0x20, L 0x40, ZL 0x80. Byte 0x07: GR 0x01, GL 0x02, headset 0x10 |
| 0x0A | 3 | left stick 12-bit (X = b0 \| (b1&0xF)<<8, Y = b1>>4 \| b2<<4), raw |
| 0x0D | 3 | right stick 12-bit, raw |
| 0x10 | 8 | mouse (optical sensor; X, Y u16 + 2 unknown) |
| 0x19 | 6 | magnetometer XYZ int16 |
| 0x1F | 2 | battery mV |
| 0x21 | 1 | charge state |
| 0x22 | 2 | battery current |
| 0x29 | 1 | always 0x01 (joycon2cpp uses it as the "is report 0x05" marker) |
| 0x2A | 4 | IMU timestamp (µs, "sometimes something else", so SDL calibrates the coefficient over 100 samples) |
| 0x2E | 2 | temperature |
| 0x30 | 6 | accel X, Y, Z int16 LE |
| 0x36 | 6 | gyro X, Y, Z int16 LE |
| 0x3C / 0x3D | 1 + 1 | GC analog triggers |

Both Joy-Con 2 halves use the **same** unified bit map. A JC2 L sets only the left-half bits and
the left stick; a JC2 R only the right half. So a pair merges by OR-ing buttons and taking each
stick from its owner. This is very convenient for the merged-Pro presentation.

Scales:
- Accel ±8 G: 4096 LSB/G per joycon2-connector, 8/32767 G/LSB per ndeadly. These agree.
- **Gyro: sources disagree.** ndeadly says ±2000 dps (about 16.4 LSB/dps). SDL's coefficient of
  34.8 rad/s full-scale over 32767 means about 2000 dps; it switches to 40.0 when the timestamp
  coefficient is odd. joycon2-connector's README says "48000 = 360°/s". **Measure on hardware.**
- Axis order and sign in SDL's unified handler: accel uses (X, Z, Y) with Y negated, and gyro the
  same. In SDL's indexing: accel[0] = d[0x30], accel[1] = d[0x34], accel[2] = −d[0x32]. Apply
  the 0x13040/0x13100 biases.
- joycon2-connector's README table puts sticks/battery/mouse at different offsets (sticks 0x08 /
  0x0B, battery 0x1C). That **contradicts** its own upstream joycon2cpp code (sticks at 0x0A /
  0x0D, mouse at 0x10), so treat the README table as wrong.
- One IMU sample per notification. Report rate over BLE at 7.5 ms intervals is **UNCONFIRMED**
  (SDL treats the motion clock as 800 Hz ticks for USB). For a Switch 1 Pro presentation (3
  samples per 0x30), repeat or interpolate the latest samples.

### 13.5 Joy-Con 2 rumble

- Write to the vibration characteristic (0x0012) or to the first 17 bytes of a 0x0016 write.
  Layout: byte 0 = 0x00 (report ID position), then 16 bytes of LRA data [NDR-HID][NDR-BT].
- Within the LRA data, SDL (USB) and joycon2cpp (BLE) agree on the first bytes:
  - byte 1 = **0x50 | (sequence & 0x0F)** (high nibble 5 = **UNCONFIRMED** meaning,
    sample-count or format);
  - bytes 2-6 = a **5-byte HD-rumble sample**. SDL's `EncodeHDRumble(hf, ha, lf, la)` packs:
    - b0 = hf low 8 bits;
    - b1 = (ha >> 4 & 0xFC) | (hf >> 8 & 0x03);
    - b2 = (ha >> 12) | (lf << 4);
    - b3 = (la & 0xC0) | (lf >> 4 & 0x3F);
    - b4 = la >> 8.

    SDL defaults are hf 0x187 and lf 0x112 (10-bit frequency codes, different from Switch 1's
    7/9-bit codes). Amplitudes are 16-bit, clamped to a 29000/65535 maximum ("not a massage
    device") [SDL-SW2].
  - joycon2cpp uses two fixed 5-byte presets: strong `93 35 36 1C 0D` and weak
    `4B 7D 80 5A 02` [JC2CPP].
- Pro 2: the same 6-byte block is repeated at 0x11 for the right actuator. GC: `03 5x <0=off,
  1=on, 2=stop>` on/off motor [SDL-SW2]. joycon2cpp uses a different GC format; the sources
  disagree.
- Send period: SDL uses 12 ms (24 ms when a Joy-Con is part of a pair).
- Converting Switch 1 HD rumble (from a host talking to a virtual Switch 1 Pro) to Switch 2:
  decode the Switch 1 4-byte values to (f, amp) per band (inverse of §12.5), then re-encode with
  the Switch 2 packing. The Switch 2 frequency-code mapping (Hz → 10-bit code) is **UNCONFIRMED**.
  A safe first version maps amplitude only and uses SDL's default frequencies.
- Vibration samples: command `0A 91 01 02 00 04 00 00 <id> 00 00 00` plays a built-in sample
  (1-7; 0 stops) [NDR-CMD]. Useful for a "connected" buzz.

### 13.6 LEDs, battery, other

- Player LEDs: command 0x09/0x07 with a pattern byte (bits 0-3). SDL uses the pattern table
  `1, 3, 7, F, 9, 5, D, 6` by player index [SDL-SW2].
- Battery: report 0x05 offset 0x1F (mV), or command 0x0B/0x03.
- Joy-Con 2 R has NFC (PN71602). The NFC protocol (command 0x01) is mostly unknown [NDR-CMD].
  Out of scope.
- The mouse sensor (feature flag 0x10) gives absolute X/Y in report 0x05 at 0x10. It could be
  exposed later as a mouse device.

### 13.7 Projects with Joy-Con 2 working on a non-Switch host

| Project | Platform | What works | Notes |
|---|---|---|---|
| TheFrano/**joycon2cpp** (MIT) https://github.com/TheFrano/joycon2cpp | Windows (WinRT BLE → ViGEm DS4) | single and dual Joy-Con 2, Pro 2, GC; buttons, sticks with calibration, gyro (DSU server), rumble presets, mouse | Best concrete BLE init reference (§13.3). Key file `app/src/bluetooth.cpp` and `JoyConDecoder.cpp` |
| Misaka10571/joycon2-connector (fork of joycon2cpp) https://github.com/Misaka10571/joycon2-connector | Windows | adds GUI, mouse mode, GL/GR, GC | README offset table inconsistent (above) |
| ndeadly/switch2_controller_research + gist script https://gist.github.com/ndeadly/7d27aa63e2f653a902a2474dbcbc08b3 | Python/bleak (any OS) | connect, view inputs, send commands | The protocol reference |
| bitaxislabs nintendo-switch-2-controllers-for-web | WebBluetooth | pairing, calibration, motion (per search summary) | **UNCONFIRMED** (site unreachable) |
| nomad-debugger/Switch2-Controllers https://github.com/nomad-debugger/Switch2-Controllers ; CareyScott/switch2controllerpc https://github.com/CareyScott/switch2controllerpc | Python/bleak | scan, monitor; virtual gamepad on Windows | not reviewed in depth |
| AlexmChadwick/Switch-2-Controller-Helper | macOS | BLE → virtual HID | motion/rumble incomplete |
| espp switch2_pro (ESP32) | ESP32 | **emulates** a Pro 2 to a console (opposite direction) | confirms GATT and pairing |
| SDL3 / Steam / Linux 7.4 | USB only | full support wired | BLE not implemented (§9.6) |

No ESP32 or Pico **host** implementation for Joy-Con 2 was found. BlueRetro support for Switch 2
is **UNCONFIRMED** (not checked).

### 13.8 Recommended Roam BT plan for the Joy-Con 2 pair

1. **Firmware:**
   - Add an LE "Nintendo S2" client path. Scan filter: company 0x0553, VID 057E. No SMP.
   - Connect at 7.5 ms. Do an MTU exchange (≥ 67).
   - Discover the service `ab7de9be-…7fd0` characteristics by UUID.
   - Enable notifications on `…7fd2` (report 0x05) and on `c765a961-…` (command response).
   - Expose to the service a raw channel: "notification from UUID X" upward, "write without
     response to UUID Y" downward. All protocol logic stays in the service.
2. **Service:**
   - Run the §13.3 init over 0x0014 (or 0x0016 with the 17-byte prefix if 0x0014 is ignored;
     **test both**) and cache calibration.
   - Merge the L and R 0x05 notifications into a virtual **Switch 1 Pro (`057E:2009`)**:
     buttons map directly (same bit meanings as Switch 1 bytes 3/4/5, minus C/GL/GR).
     Sticks are already 12-bit packed the same way.
     The IMU converts int16 accel/gyro to Switch 1 scale (accel is already 4096/G; rescale
     gyro once measured).
     Serve stick calibration to the host in **Switch 1 SPI format** (0x603D layout,
     re-ordered from the Switch 2 neutral/max/min triples) and IMU calibration as neutral
     defaults. Biases are applied in the service.
   - Map rumble Switch 1 → Switch 2 (§13.5).
3. Later, optionally, present a wired Switch 2 Joy-Con pair (2066 + 2067, with a bulk command
   interface) once WinUSB binding is solved, to get native C-button/GL/GR/mouse support in SDL
   and Steam.

---

### Additional sources for §12-§13

| Tag | Source |
|---|---|
| SDL-HJ | SDL `src/joystick/hidapi/SDL_hidapijoystick.c` (`HIDAPI_CreateCombinedJoyCons`): https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapijoystick.c |
| SDL-SW2 (read in full this pass) | `SDL_hidapi_switch2.c` init table, `EncodeHDRumble`, `UpdateRumble`, unified/device-specific handlers: https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_switch2.c |
| DN-RUM | dekuNukem `rumble_data_table.md`: https://github.com/dekuNukem/Nintendo_Switch_Reverse_Engineering/blob/master/rumble_data_table.md |
| JC2CPP | TheFrano/joycon2cpp (MIT), `app/src/bluetooth.cpp` (UUIDs, init tables, rumble), `app/src/JoyConDecoder.cpp` (offsets 0x0A/0x0D sticks, 0x10 mouse, 0x29 marker, 0x30 accel, 0x36 gyro): https://github.com/TheFrano/joycon2cpp |
| NDR-PY | ndeadly gist, Python/bleak Switch 2 controller tool: https://gist.github.com/ndeadly/7d27aa63e2f653a902a2474dbcbc08b3 |
| SB-JC2 / SB-PRO2 | SwitchBrew wiki https://switchbrew.org/wiki/Joy-Con_2 (hardware: MT3689 SoC, ICM-42670-P IMU, AK09919C compass, NFC on R) and https://switchbrew.org/wiki/Switch_2:_Pro_Controller (INIT_CMD = 03/0D) |
| JOYCOND | DanielOgorchock/joycond: https://github.com/DanielOgorchock/joycond |
| PCG-JC / GR-JC | PC Gamer https://pcgamer.com/steam-finally-adds-support-for-nintendo-joy-con-controllers ; GamesRadar https://www.gamesradar.com/steams-adding-official-switch-joy-con-support |
