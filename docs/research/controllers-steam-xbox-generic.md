# Steam, Xbox (Bluetooth variants) and generic Bluetooth gamepads: reference for Roam BT

Researched 2026-12-15. Covers the Steam Controller (2015) and Steam Controller (2026, "Triton"/"Ibex"),
every Xbox Bluetooth firmware/PID variant, and generic or third-party Bluetooth pads (8BitDo, GameSir,
Stadia, Luna, PowerA, Android-style, MFi). Every fact names its source (short tags; full URLs in
section 8). **UNCONFIRMED** marks anything no source confirmed. Formats are described in my own words.
No GPL code is copied.

Conventions: byte offsets are 0-based and **include the report ID at byte 0** unless a table says
otherwise. "BT" = the report as Roam BT's node forwards it (report ID first). 16-bit fields are little-endian.
"360" = the XUSB wired Xbox 360 report Roam BT already emits (045E:028E).

---

## 0. Summary, most important first

### Blockers

1. **Do not pass Xbox Bluetooth controllers through as USB HID with their own VID/PID. Convert them.**
   Windows gives XInput to Bluetooth Xbox pads only through the `xinputhid` filter. On this PC,
   `C:\Windows\INF\xinputhid.inf` binds it only to `BTHENUM\{00001124…}_VID&0002045e_PID&xxxx` (Classic),
   `BTHLEDevice\{00001812…}_Dev_VID&02045e_PID&xxxx` (BLE) and `HID\VID_045E&PID_xxxx&IG_00`
   (children of the wired GIP driver). A USB/IP HID device matches none of these, so it gets no XInput.
   SDL also selects its Xbox parser by bus type, so a "USB" device with a Bluetooth PID gets the wrong
   parser (section 5.3). The existing "act as Xbox 360" path is the right default for the whole family.
2. **Presenting a Steam Controller to Steam as the wired Valve device (28DE:1102 or 28DE:1302) needs
   GET_REPORT.** Steam's protocol is "SET_REPORT feature with a command, then GET_REPORT feature to read
   the reply". SDL's driver aborts initialisation if the `ID_GET_ATTRIBUTES_VALUES` (0x83) reply cannot
   be read [SDL-steam]. Linux reads the serial (0xAE), attributes (0x83) and wireless state (0xB4) the
   same way [Linux-hid-steam]. Without GET_REPORT, the only alternative is to answer from a synthetic
   cache, which is risky: Steam may decide to push a firmware update based on what we report
   (**UNCONFIRMED**; Steam is closed source). **"Act as Xbox 360" for both Steam Controllers needs no
   GET_REPORT.** It only needs feature *writes* to turn lizard mode off.
3. **No controller in this file needs non-HID BLE (custom GATT).** The Steam Controller (2015, BLE
   firmware) and Steam Controller 2026 also expose a Valve vendor GATT service
   `100F6C32-1735-4313-B402-38567131E5F3`. Only SDL's iOS/macOS CoreBluetooth backend uses it, because
   iOS hides HOGP [SDL-hid.m]. On Windows and Linux, SDL and the kernel use ordinary HOGP report ID 0x03
   (2015) or 0x45/0x01 (2026) [SDL-steam, Linux-hid-steam]. BTstack `hids_client` should be enough.
   **UNCONFIRMED** whether every 2026 report (for example the timestamped 0x47) is also on HOGP.
4. **Feature-report write mechanics matter on BLE.** Xbox Elite 2 BLE (0x0B22) needs output reports sent
   as an acknowledged ATT Write Request. xpadneo forces this with SET_REPORT [xpadneo-device]. Check that
   the node's HOGP output path uses Write Request (with response), not Write Command, at least for Microsoft
   BLE pads.

### Findings that change the design

5. **One Xbox profile can cover every firmware if it parses by descriptor signature, not by PID.** Three
   layouts exist (section 3.2):
   - **W:** "Windows-mode", 16-byte report, 10 buttons, triggers on Z/Rz.
   - **A:** "Android/Linux-mode" Classic, 17 bytes, 15 buttons, View on Consumer AC Back, Guide in report 2.
   - **B:** BLE 5.x, 17 to 20 bytes, 15 buttons, View/Guide as buttons 11/13, Share on Consumer Record.

   The same PID 0x02FD has been seen with both W and A descriptors [xpadneo-desc-xb1s-win,
   xpadneo-desc-xb1s-linux]. Rumble report 0x03 is identical in all of them.
6. **The Xbox trigger loss in generic passthrough has a likely mechanism.** Microsoft's DirectInput axis
   table maps Simulation Accelerator to the Y axis and Brake to Rz [MS-axis]. The Xbox BT descriptor
   already uses Y (left stick) and Rz (right stick Y), so the triggers have nowhere to go. The mechanism is
   **UNCONFIRMED** (legacy document), but it matches the hardware observation. Layout W (Z/Rz triggers)
   would survive DirectInput.
7. **Elite paddles and the Series Share button have no Xbox 360 equivalent.** Options are in section 4.3.
   Recommended: honour the on-controller profiles, add a companion HID device for profile-0 paddles and
   Share, and keep a GIP (wired Xbox One) family profile as later work.
8. **SDL GUIDs for passthrough devices match the Windows database entries.** The SDL GUID is
   bus, name CRC, VID, PID, version, driver bytes. Every Windows entry in SDL_GameControllerDB uses bus
   0x0003 (USB), even for Bluetooth pads (for example the 8BitDo Pro 2 BT, 2DC8:6006, is
   `03000000c82d00000660…`). The lookup ignores the CRC and falls back to ignoring the version, so a
   USB/IP device with the same VID/PID matches [SDL-gamepad, GCDB]. Linux `05000000…` entries never
   apply on Windows.
9. **Passing VID/PID through verbatim is correct even when the "VID" is a Bluetooth SIG company ID.**
   For example, Luna BT is 0171:0419 while Luna USB is 1949:0419. The databases key on exactly what the
   device reported [GCDB].
10. **Default for generic pads:** convert to 360 when the descriptor is a "standard gamepad". That means
    a Game Pad or Joystick application collection with X/Y, a second stick, a hat and at least 10 buttons,
    and the device is not a wheel, flight stick or arcade stick. Otherwise pass through. Always keep a
    per-device override (section 7).

---

## 1. Steam Controller (2015, "D0G")

### 1.1 IDs and transports

| VID:PID | Name in source | Transport | Notes |
|---|---|---|---|
| 28DE:1102 | `D0G_PID` / `USB_DEVICE_ID_STEAM_CONTROLLER` | USB cable | Composite: if0 mouse, if1 keyboard, **if2 = controller** (vendor HID) [Linux-hid-steam, SDL-steam] |
| 28DE:1142 | `D0GGLE_PID` / `..._WIRELESS` | Valve 2.4 GHz dongle | if0 keyboard, if1–4 = controller slots [Linux-hid-steam] |
| 28DE:1105 | `D0G_BLE_PID` | BLE | Older BLE firmware [SDL-consts] |
| 28DE:1106 | `D0G_BLE2_PID` | BLE | Current BLE firmware. This is what Roam BT will see [SDL-consts, SDL-hid.m] |
| 28DE:1101/1103/1104/2202 | CHELL/ELI/FREEMAN/BASTILLE | prototypes | [SDL-consts] |
| 28DE:11FF | Steam Virtual Gamepad | — | Steam's own virtual pad, treated as XInput by SDL [SDL-joystick] |

- **BLE needs special firmware.** The controller has to be flashed with the BLE firmware from Steam
  first. The BLE firmware stores two Bluetooth bonds [Valve-FAQ].
- **The Linux kernel does not support the 2015 controller over BLE.** `hid-steam` has no 0x1106 entry.
  SDL supports it on every desktop OS. The SDL hint defaults to off on Android, iOS and tvOS only
  [SDL-steam].

### 1.2 BLE (HOGP) transport (what the node sees)

- **HID service** (gist, partly guessed by its author [gist-BLE]): three Input reports, one Output, one
  Feature, and the Report Map.
  - In lizard mode the inputs are keyboard, mouse, and a vendor report that carries battery about once a
    second.
  - After lizard mode is turned off, the vendor report carries all controller state.
- **Vendor report ID = 0x03** for both input and feature (`BLE_REPORT_NUMBER`) [SDL-steam].
  - Input packets are 20 bytes including the ID: byte 0 = 0x03, byte 1 = segment header, bytes 2–19 =
    18 data bytes. CoreBluetooth sees 19 bytes without the ID [SDL-hid.m].
  - **Segment header:** bit 7 (0x80) = data, bit 6 (0x40) = last segment, bits 0–2 = segment index.
    Up to 8 segments, 144 bytes after reassembly. The gist saw `0x8n` for "more follows" and `0xCn` for
    "last" [SDL-steam, gist-BLE].
  - On Windows and macOS, SDL's feature reads skip a duplicated report-ID byte. **Do not rely on this
    quirk.** It belongs to the Windows/macOS HID stacks, not to the device [SDL-steam].
- **Feature writes (commands) on BLE.** The 64-byte command buffer (`type, length, payload…`) is split
  into 18-byte chunks, and each chunk is sent as `03 <hdr> <18 bytes>`. SDL does not retry BLE writes.
  - Example, CLEAR_DIGITAL_MAPPINGS: `03 C0 81 00 … 00` (20 bytes). SDL sends only the type byte, with
    no length byte, for this command [SDL-steam].
- **Feature reads on BLE.** These are GATT reads of the Feature report characteristic. SDL retries up to
  8 times (`BLE_MAX_READ_RETRIES`) [SDL-steam]. **Roam BT cannot do this today.**

### 1.3 Reassembled BLE state message (`k_EBLEReportState` = 4)

After reassembly:
- The low nibble of byte 0 is 4 (state) or 5 (status/battery).
- The **high nibble of byte 0 plus all of byte 1 form a 12-bit "chunk present" mask**.
- The chunks follow in this order, each present only if its bit is set [SDL-structs, SDL-steam]:

| Mask | Chunk | Bytes | Content |
|---|---|---|---|
| 0x0010 | `k_EBLEButtonChunk1` | 3 | Button bits 0–23 (same bit assignments as wired, 1.5) |
| 0x0020 | `k_EBLEButtonChunk2` | 2 | Left trigger, right trigger, 1 byte each. SDL expands as `(x<<7)\|x` |
| 0x0040 | `k_EBLEButtonChunk3` | 3 | Button bytes 5–7 of the 64-bit field |
| 0x0080 | `k_EBLELeftJoystickChunk` | 4 | Stick X, Y, int16 each |
| 0x0100 | `k_EBLELeftTrackpadChunk` | 4 | Left pad X, Y, int16. SDL rotates it 15° |
| 0x0200 | `k_EBLERightTrackpadChunk` | 4 | Right pad X, Y, int16. SDL rotates it −15° |
| 0x0400 | `k_EBLEIMUAccelChunk` | 6 | Accel X, Y, Z |
| 0x0800 | `k_EBLEIMUGyroChunk` | 6 | Gyro X, Y, Z |
| 0x1000 | `k_EBLEIMUQuatChunk` | 16 | Quaternion |

Status message (type 5): the gist decoded battery voltage in mV at offset 12–13 of its example. This is
**UNCONFIRMED** beyond two samples [gist-BLE].

### 1.4 Command (feature report) protocol: shared by USB, dongle and BLE

**Framing.** USB uses report ID 0 and 64 bytes of data. SDL uses a 65-byte buffer and retries up to
50 times with a 500 µs delay. Linux retries up to 50 times with a 20 ms delay on EPIPE.

| Byte | Field |
|---|---|
| 0 | type (command ID) |
| 1 | length of the payload |
| 2… | payload |

**Replies** are read back with GET_REPORT feature. Byte 0 of the reply echoes the command.
[SDL-structs, SDL-steam, Linux-hid-steam]

**Command IDs** [SDL-consts]. Those marked * are used by SDL or Linux.

| ID | Name | ID | Name |
|---|---|---|---|
| 0x80* | SET_DIGITAL_MAPPINGS | 0x8F* | TRIGGER_HAPTIC_PULSE |
| 0x81* | CLEAR_DIGITAL_MAPPINGS (lizard buttons off) | 0x9F* | TURN_OFF_CONTROLLER |
| 0x82 | GET_DIGITAL_MAPPINGS | 0xA1* | GET_DEVICE_INFO |
| 0x83* | GET_ATTRIBUTES_VALUES | 0xAD* | ENABLE_PAIRING (dongle) |
| 0x85* | SET_DEFAULT_DIGITAL_MAPPINGS (lizard back on) | 0xAE* | GET_STRING_ATTRIBUTE (serial) |
| 0x86 | FACTORY_RESET | 0xB3*/0xB4* | DONGLE_COMMIT_DEVICE / DONGLE_GET_WIRELESS_STATE |
| 0x87* | SET_SETTINGS_VALUES | 0xB6* | PLAY_AUDIO |
| 0x89 | GET_SETTINGS_VALUES | 0xBA | GET_CHIPID |
| 0x8D | SET_CONTROLLER_MODE | 0xBF/0xC0/0xC3 | calibrate joystick / triggers / analog |
| 0x8E* | LOAD_DEFAULT_SETTINGS | 0xCE | RESET_IMU |
| | | 0xEA/0xEB* | Deck-only haptic / rumble |

**SET_SETTINGS_VALUES (0x87).** Payload = up to 20 triplets of `setting (u8), value (u16 LE)`. Length
= 3 × count. Relevant settings (decimal) [SDL-consts, Linux-hid-steam]:

| Num | Setting | Values |
|---|---|---|
| 7 / 8 | LEFT_ / RIGHT_TRACKPAD_MODE | 0 absolute mouse (lizard default for right pad), 1 relative mouse, …, **7 NONE** |
| 9 | LIZARD_MODE | 0 off, 1 on (Deck and 2026 only, per Linux) |
| 24 | SMOOTH_ABSOLUTE_MOUSE | 0 |
| 45 | LED_USER_BRIGHTNESS | Home LED |
| 48 | IMU_MODE | bit flags: 0x01 steering, 0x02 tilt, 0x04 orientation, **0x08 raw accel, 0x10 raw gyro** |
| 49 | WIRELESS_PACKET_VERSION | SDL sets **2** |
| 70 | HAPTICS_ENABLED | |
| 71 | STEAM_WATCHDOG_ENABLE | 0 = no automatic return to lizard mode (Deck/2026) |

**Leaving lizard mode, 2015 controller.**

- **SDL (`ResetSteamController`), same on every transport:**
  1. 0x83 GET_ATTRIBUTES and **read the reply**. A failed read aborts the open.
  2. 0x81 CLEAR_DIGITAL_MAPPINGS.
  3. 0x8E LOAD_DEFAULT_SETTINGS.
  4. 0x87 with {49=2, 7=7, 8=7, 24=0}. In bytes: `87 0C 31 02 00 07 07 00 08 07 00 18 00 00`.

  When closing, SDL restores lizard mode: 0x85, then 0x8E, then right pad = 0 (absolute mouse)
  [SDL-steam].
- **Linux:** 0x81, then `87 06 07 07 00 08 07 00` (both trackpads NONE). To re-enable lizard mode it
  sends 0x85, then 0x8E [Linux-hid-steam].
- **For Roam BT's 360 mode, only steps 2–4 are needed, and they are all writes.** No GET_REPORT is needed.

**Attributes reply (0x83).** Up to 12 entries of `tag (u8), value (u32)`:
- 0 UNIQUE_ID, 1 PRODUCT_ID, 2 CAPABILITIES, 3 FIRMWARE_VERSION, 4 FIRMWARE_BUILD_TIME,
  5 RADIO_FW_BUILD_TIME, 9 BOARD_REVISION, 10 BOOTLOADER_BUILD_TIME, **11 CONNECTION_INTERVAL_IN_US**.
- SDL uses only tag 11, to set its sensor rate (default 9000 µs) [SDL-consts, SDL-steam].

**Haptics.** The 2015 controller has two trackpad voice-coil actuators and no rumble motors.
- `TRIGGER_HAPTIC_PULSE` (0x8F), payload 9 bytes:

  | Field | Size |
  |---|---|
  | which pad (0/1) | u8 |
  | pulse duration µs | u16 |
  | interval µs | u16 |
  | count | u16 |
  | dB gain | s16 in SDL's struct, u8 as sent by Linux |
  | priority | u8 |

  In Linux's bytes: `8F 08 pad durLE intLE cntLE gain`. Linux swaps pad 0 and 1 [SDL-structs,
  Linux-hid-steam].
- SDL's 2015 driver returns "unsupported" for rumble.
- **Mapping 360 rumble to pulses is Roam BT's own design choice** (for example, a pulse train whose
  interval shrinks as magnitude grows, strong → left pad, weak → right pad). **UNCONFIRMED** how Steam
  itself does it.

### 1.5 Wired/dongle input report (what Steam expects from 28DE:1102 interface 2)

64-byte input, no report ID on interface 2. Header and state packet [SDL-structs, Linux-hid-steam]:

| Offset | Field |
|---|---|
| 0–1 | report version = 0x0001 |
| 2 | type: 1 STATE, 2 DEBUG, 3 WIRELESS (byte 4: 1 disconnect, 2 connect), 4 STATUS (battery mV at 12–13, % at 14), 7 BLE_STATE, 9 DECK_STATE |
| 3 | length |
| 4–7 | packet number (SDL drops repeats) |
| 8–10 | button bits 0–23 (table below) |
| 11 / 12 | left / right trigger, u8 (overlaps the 64-bit button field) |
| 13–15 | more button bits (unused by drivers) |
| 16–19 | sLeftPadX/Y, int16 (**shared with the stick**, see below) |
| 20–23 | sRightPadX/Y, int16 |
| 24–27 | sTriggerL/R, u16 (16-bit copies of 11/12) |
| 28–33 | accel X, Y, Z |
| 34–39 | gyro X, Y, Z |
| 40–47 | orientation quaternion W, X, Y, Z (int16) |

**Button bits** (bit n of the 64-bit field at offset 8) [SDL-steam]:

| Bit | Mask | Control | Bit | Mask | Control |
|---|---|---|---|---|---|
| 0 | 0x000001 | RT full press (digital) | 12 | 0x001000 | Back (left of Steam) |
| 1 | 0x000002 | LT full press (digital) | 13 | 0x002000 | Steam |
| 2 | 0x000004 | RB | 14 | 0x004000 | Start (right of Steam) |
| 3 | 0x000008 | LB | 15 | 0x008000 | left grip |
| 4 | 0x000010 | Y | 16 | 0x010000 | right grip |
| 5 | 0x000020 | B | 17 | 0x020000 | left pad click |
| 6 | 0x000040 | X | 18 | 0x040000 | right pad click |
| 7 | 0x000080 | A | 19 | 0x080000 | left pad touched |
| 8–11 | 0x100/0x200/0x400/0x800 | left-pad quadrant Up / Right / Left / Down | 20 | 0x100000 | right pad touched |
| | | | 22 | 0x400000 | stick click |
| | | | 23 | 0x800000 | "left pad and stick both active" |

**Stick and left pad share fields 16–19.** When the finger is on the left pad (bit 19), the fields carry
the pad. Otherwise they carry the stick. When both are in use, the firmware alternates packets and sets
bit 23 [Linux-hid-steam, SDL-steam].

The BLE format (1.3) carries the stick and the pad separately. A BLE-to-wired converter must recreate the
interleave, or always send the stick and drop the left pad (lossy).

### 1.6 Is "present as wired 28DE:1102" feasible?

**Requirements:**
- USB composite device with interfaces 0 and 1 (mouse and keyboard can be stub HID interfaces) and
  **interface 2 = the Valve vendor HID** with a 64-byte input and a 64-byte feature report on report ID 0.
- SDL accepts the wired controller only on interface 2 [SDL-steam]. Linux picks the interface that has
  feature reports [Linux-hid-steam].

**Conversion work:**
- Input: BLE state chunks to type-1 state packets, with the shared stick/pad field and an incrementing
  packet number.
- Output: 64-byte feature writes to 18-byte BLE segments.

**Blocker: replies.**
- Every GET command (0x83, 0xAE, 0xA1, 0x89, …) needs a GET_REPORT that is relayed to the controller, or
  a locally synthesized reply.
- Synthesizing is possible for the commands SDL uses. For 0x83, a plausible attribute set with tag 11 =
  the real BLE connection interval.
- **Steam's exact command set, and whether it pushes firmware based on the reported build time, is
  UNCONFIRMED.** If emulating, block or refuse firmware-update traffic.

**Verdict:**
- Implement **"act as Xbox 360"** first: feature writes only, no GET_REPORT.
- Implement wired emulation only after the tunnel gains GET_REPORT. BTstack has it for LE: in
  `hids_client` a feature GET is a GATT read of the Report characteristic (**UNCONFIRMED** API name;
  check `hids_client.h`).

**Passthrough as 28DE:1106 over USB is not viable.** SDL treats it as non-Bluetooth, requires interface 2
and expects wired framing [SDL-steam].

**Suggested 360 mapping for the 2015 controller** (follows SDL's gamepad mapping [SDL-steam]):

| Steam control | 360 control |
|---|---|
| A, B, X, Y | A, B, X, Y |
| LB, RB | LB, RB |
| Triggers, analog bytes | LT, RT |
| Stick | Left stick |
| Right pad X/Y | Right stick. Report 0 when right pad touched (bit 20) is clear |
| Right pad click | RS |
| Stick click | LS |
| Left-pad quadrants (bits 8–11) | D-pad |
| Back / Start / Steam | Back / Start / Guide |
| Grips, left pad click | No equivalent: same options as Elite paddles (4.3) |

Gyro is lost in 360 mode.

---

## 2. Steam Controller (2026, "Triton"/"Ibex") and Steam Deck

### 2.1 Product and IDs

- The Steam Controller (2026) launched 2026-05-04 at US$99 [PCGamer, Destructoid].
  - Connectivity: Bluetooth, the 2.4 GHz "Puck" (up to four pads), the Steam Machine's receiver, or USB.
  - Controls: TMR sticks, two square trackpads, gyro with grip sense, four rear buttons.

| VID:PID | Name (SDL / Linux) | Transport |
|---|---|---|
| 28DE:1302 | `STEAM_TRITON` / `STEAM_CONTROLLER_IBEX` | USB |
| 28DE:1303 | `STEAM_TRITON_BLE` / `IBEX_BLE` | **BLE (HOGP on Windows/Linux)** |
| 28DE:1304 | `PROTEUS_DONGLE` / `PROTEUS` | Puck (slots on interfaces 2–5, pogo-pin interface 6) |
| 28DE:1305 | `NEREID_DONGLE` / `NEREID` | Steam Machine internal receiver |

[SDL-usbids, Linux-hid-ids, Linux-hid-steam]

### 2.2 Reports

Triton does not use the 2015 64-byte `ValveInReport` framing. It uses ordinary numbered reports
[SDL-structs, Linux-hid-steam]:

- Inputs:
  - 0x42 CONTROLLER_STATE: 54 bytes with ID, full IMU with quaternion. Wired and dongle.
  - **0x45 CONTROLLER_STATE_BLE**: 46 bytes with ID, no quaternion.
  - 0x47 STATE with a 32-bit timestamp.
  - 0x43 BATTERY: 15 bytes.
  - 0x79 WIRELESS: 2 bytes; 1 = disconnect, 2 = connect.
- Outputs: 0x80 RUMBLE, 0x81 PULSE, 0x82 COMMAND, 0x83 LFO_TONE, 0x84 LOG_SWEEP, 0x85 SCRIPT.
- **Feature report ID 1** carries the same `type, length, payload` command messages as 1.4.

**State 0x45 / 0x42 offsets** (with ID at 0):

| Offset | Field |
|---|---|
| 1 | seq |
| 2–5 | buttons (u32) |
| 6–7 | LT (int16) |
| 8–9 | RT (int16) |
| 10–13 | left stick X, Y |
| 14–17 | right stick X, Y |
| 18–21 | left pad X, Y |
| 22–23 | left pad pressure |
| 24–27 | right pad X, Y |
| 28–29 | right pad pressure |
| 30–33 | IMU timestamp |
| 34–39 | accel |
| 40–45 | gyro |
| 46–53 | quaternion (0x42 only) |

Stick Y is up-positive, like XInput's: SDL and Linux negate it for their own down-positive axes, as SDL
also does XInput's [SDL-triton, Linux-hid-steam]. Copy it into a 360 report unchanged.

**Button bits (u32 at offset 2)** [SDL-triton]:

| Mask | Control | Mask | Control |
|---|---|---|---|
| 0x1 | A | 0x10000 | Steam |
| 0x2 | B | 0x20000 | L4 |
| 0x4 | X | 0x40000 | L5 |
| 0x8 | Y | 0x80000 | L (bumper) |
| 0x10 | QAM ("…") | 0x100000 | right stick touch |
| 0x20 | R3 | 0x200000 | right pad touch |
| 0x40 | View | 0x400000 | right pad click |
| 0x80 | R4 | 0x800000 | RT click |
| 0x100 | R5 | 0x1000000 | left stick touch |
| 0x200 | R (bumper) | 0x2000000 | left pad touch |
| 0x400 | D-pad down | 0x4000000 | left pad click |
| 0x800 | D-pad right | 0x8000000 | LT click |
| 0x1000 | D-pad left | 0x10000000 | right grip touch |
| 0x2000 | D-pad up | 0x20000000 | left grip touch |
| 0x4000 | Menu | | |
| 0x8000 | L3 | | |

SDL maps the rear buttons as paddles: R4 → right paddle 1, L4 → left paddle 1, R5 → right paddle 2,
L5 → left paddle 2.

### 2.3 Lizard mode and haptics

- **Lizard mode off.** Send feature report ID 1 with 0x87 and settings {9 LIZARD_MODE = 0, optionally
  48 IMU_MODE = 0x18}.
  - SDL **resends this every 3000 ms** because the firmware watchdog re-enables lizard mode [SDL-triton].
  - Linux instead also writes setting 71 STEAM_WATCHDOG_ENABLE = 0: `87 06 09 00 00 47 00 00`
    [Linux-hid-steam].
  - Roam BT should do both. Writes only; no GET_REPORT needed.
- **Rumble:** output 0x80, 10 bytes:

  | Byte | Field |
  |---|---|
  | 0 | 0x80 |
  | 1 | type |
  | 2–3 | intensity, u16 |
  | 4–5 | left speed, u16 |
  | 6 | left gain, s8 |
  | 7–8 | right speed, u16 |
  | 9 | right gain, s8 |

  SDL sends type 0, intensity 0, left speed = low-frequency motor, right speed = high-frequency motor,
  gains 0.
  - **Resend every 40 ms while non-zero.** The hardware safety timeout is about 50 ms
    [SDL-triton, SDL-structs]. Linux throttles to 20 Hz.
- **Pulse:** output 0x81, 8 bytes: side (u8), on_us (u16), off_us (u16), repeat (u16).
- **360 mode:** feasible with no GET_REPORT. Map 360 rumble to 0x80 with the 40 ms resend.
- **Wired emulation (28DE:1302) for Steam:** same GET_REPORT blocker as 1.6. Linux reads the serial and
  attributes with GET_REPORT.

### 2.4 Steam Deck (28DE:1205), briefly

The Deck is not a Bluetooth device, so it is only relevant as a protocol relative:
- Input type 9 `DECK_STATE` in the 64-byte framing: buttons u64 at 8, pads 16–23, IMU 24–35,
  trigger u16 at 44/46, sticks at 48–55 [Linux-hid-steam, SDL-structs].
- Rumble 0xEB (Linux, non-Ibex): `EB 09 intensity(u16) leftSpeed(u16) rightSpeed(u16) leftGain rightGain`.

### 2.5 HORIPAD Steam

0F0D:0196 BT and 0F0D:01AB USB. SDL has a dedicated driver (`SDL_hidapi_steam_hori.c`) [SDL-usbids].
**UNCONFIRMED:** not researched.

---

## 3. Xbox controllers over Bluetooth

### 3.1 PIDs and firmware generations

VID 045E throughout. Names from [SDL-usbids, Linux-hid-ids, xpadneo-core]. Firmware notes from SDL
source comments [SDL-xboxone].

| PID | Controller | Link | Firmware generation | Report 1 size (with ID) |
|---|---|---|---|---|
| 0x02E0 | Xbox One S (model 1708), original firmware | Classic | 3.1.1221 | **16** (layout W); Guide in report 2 |
| 0x02FD | Xbox One S, updated firmware | Classic | 4.8.1923 | **17** (layout A); also seen with the W descriptor (3.2) |
| 0x0B20 | Xbox One S, firmware 5.x | BLE | 5.x | 17 (layout B) |
| 0x0B13 | Xbox Series X\|S (model 1914) | BLE | 5.5.2641 and later | 17 (layout B) + Share |
| 0x0B05 | Elite Series 2 (model 1797) | Classic | 4.7.1872: **55**; 4.8.1908: 39 (SDL's comment says 33; code and xpadneo descriptor say 39) | layout A + vendor bytes |
| 0x0B22 | Elite Series 2 | BLE | 5.11.3112: 19; **5.13+: 20** | layout B + profile/paddle bytes |
| 0x0B0C | Adaptive Controller | Classic | — | **UNCONFIRMED** (SDL treats it as BT Xbox One) |
| 0x0B21 | Adaptive Controller | BLE | — | **UNCONFIRMED**; probably layout B |
| 0x0B4F | Xbox Wireless Adapter "Nano" (BLE) | BLE | — | 16, own button bits; no rumble [SDL-xboxone, xpadneo README] |
| 0x0B02, 0x0B23–0B27 (BLE), 0x0B28–0B2F (Classic) | listed in this PC's `xinputhid.inf` | — | — | **UNCONFIRMED**: unknown or future models |

**Clones that reuse Microsoft IDs** [xpadneo-quirks, xpadneo README]:

| Clone | Reports as | Version field |
|---|---|---|
| GameSir Nova 2 Lite | 045E:02E0 | 0x011B |
| GameSir T4 Nova Lite | 045E:0B13 | 0x0023 |
| 8BitDo pads in X-input BT mode | 045E:02E0 | — |
| ASUS ROG Raikiri Pro | 0B05:1ABD, with the 0x0B13 descriptor | — |

xpadneo detects clones by MAC OUI (98:B6:EA, 98:B6:EC, A0:5A:54, A0:5A:5D, E4:17:D8) and by the version
field. Clones often lack pulse timing, trigger rumble, or the correct motor-mask order.

xpadneo version thresholds: below 0x0500 = Classic firmware; 0x0500 and above = BLE; 0x0903 is known
buggy [xpadneo-core].

### 3.2 Report 1 layouts

#### Layout W: "Windows mode" (0x02E0; also 8BitDo X-input BT; also 0x02FD in one dump)

307-byte descriptor. Reports: 1 input (16 bytes), 2 input (2), 3 output (9), 4 input (2)
[xpadneo-desc-xb1s-win, xpadneo-desc-8bitdo].

| Offset | Usage | Format | → 360 |
|---|---|---|---|
| 1–2 | GD X | u16 0–65534 | LX = v − 32768 |
| 3–4 | GD Y | u16 | LY = 32767 − (v − 32768) clamp (HID Y grows downward) |
| 5–6 | GD **Rx** | u16 | RX |
| 7–8 | GD **Ry** | u16 | RY (invert) |
| 9–10 | GD **Z**, 10-bit + 6 pad | 0–1023 | LT = v >> 2 |
| 11–12 | GD **Rz**, 10-bit + 6 pad | 0–1023 | RT = v >> 2 |
| 13 low nibble | Hat | 1–8 = N, NE, E, SE, S, SW, W, NW; 0 = centred | D-pad |
| 14 | Buttons 1–8 | 0x01 A, 0x02 B, 0x04 X, 0x08 Y, 0x10 LB, 0x20 RB, 0x40 View, 0x80 Menu | |
| 15 | Buttons 9–10 | 0x01 LS, 0x02 RS | |

Report 2, byte 1 bit 0 = **Guide**. The usage is Generic Desktop System Main Menu (0x85)
[xpadneo-desc-xb1s-win]. SDL reads report 2 byte 1 bit 0 [SDL-xboxone].

Layout W's button bits come from SDL's 16-byte handler [SDL-xboxone]. The 8BitDo btmon capture agrees on
positions [xpadneo-desc-8bitdo]. SDL's descriptor path also maps 10-bit Z/Rz to triggers.

#### Layout A: "Android/Linux mode" Classic (0x02FD 4.8; Elite 2 0x0B05 4.x)

335-byte descriptor for 0x02FD; 1038 bytes for 0x0B05 [xpadneo-desc-xb1s-linux, xpadneo-desc-xbe2-linux].

| Offset | Usage | Format |
|---|---|---|
| 1–2, 3–4 | GD X, Y (left stick) | u16 |
| 5–6, 7–8 | GD **Z, Rz** (right stick) | u16 |
| 9–10 | Sim **Brake** (LT), 10-bit | 0–1023 |
| 11–12 | Sim **Accelerator** (RT), 10-bit | 0–1023 |
| 13 low nibble | Hat | 1–8, 0 = centred |
| 14–15 | Buttons 1–15 (bit n−1) | see button table |
| 16 bit 0 | **Consumer AC Back (0x224) = View** | |

- **Report 2:** Consumer AC Home (0x223) = Guide.
- **Report 4:** battery, 0–255.
- **0x0B05 only:** bytes 17–38 are a Consumer collection of 22 one-byte fields (Assign Selection 0x81,
  Enter Channel 0x84, Order Movie 0x85, …). Reports 5–11 are keyboard and vendor reports
  [xpadneo-desc-xbe2-linux].
- **Guide sources disagree.** xpadneo's 0x02FD bitmap also lists the Xbox button as Button 13.
  - Handle both report 2 and button 13.
  - SDL does: it stops reading button 13 once it has seen a report-2 Guide packet [SDL-xboxone].

#### Layout B: BLE firmware 5.x (0x0B20, 0x0B13, 0x0B22; probably 0x0B21)

283-byte descriptor for 0x0B13 [xpadneo-desc-xbxs]; 464 bytes for Elite 0x0B22 [xpadneo-desc-xbe2-ble].
Bytes 1–13 are as in layout A (X, Y, Z, Rz, Brake, Accelerator, hat).

| Offset | Content |
|---|---|
| 14–15 | Buttons 1–15. **View = button 11, Menu = 12, Guide = 13** (no report 2) |
| 16 bit 0 | **Consumer Record (0xB2) = Share** (Series X\|S). On Elite 2 BLE this physical button is the **Profile** button [xpadneo README] |
| *Elite 0x0B22, 20-byte report:* 17 | Consumer 0x85, low 2 bits = **active profile 0–3** |
| 18 | Consumer 0x99, low nibble = trigger-stop modes (left bits 0–1, right bits 2–3: 0 full, 1 half, 2 digital) |
| 19 | Consumer 0x81 Assign Selection, low nibble = **paddles** |

Report 3 = output (rumble). 0x0B13 declares no battery report.

#### Button numbering, layouts A and B

The button numbers follow the Linux `BTN_GAMEPAD` order. Linux maps Button usage n in a Game Pad
collection to `BTN_GAMEPAD + n − 1` [Linux-hid-input].

| Usage | Linux name | Xbox | Byte.bit | 360 |
|---|---|---|---|---|
| 1 | A | A | 14.0 | A |
| 2 | B | B | 14.1 | B |
| 3 | C | — | 14.2 | — |
| 4 | X | X | 14.3 | X |
| 5 | Y | Y | 14.4 | Y |
| 6 | Z | — | 14.5 | — |
| 7 | TL | LB | 14.6 | LB |
| 8 | TR | RB | 14.7 | RB |
| 9 | TL2 | — | 15.0 | — |
| 10 | TR2 | — | 15.1 | — |
| 11 | SELECT | View (layout B only) | 15.2 | Back |
| 12 | START | Menu | 15.3 | Start |
| 13 | MODE | Guide (layout B; maybe A) | 15.4 | Guide |
| 14 | THUMBL | LS | 15.5 | LS |
| 15 | THUMBR | RS | 15.6 | RS |

This matches Roam BT's verified mapping for 0x0B13.

**Elite paddles.**

| Firmware | Report 1 size | Paddle byte | Profile/"mapped" byte |
|---|---|---|---|
| 4.7 (0x0B05) | 55 | 33 | 35 |
| 4.8 (0x0B05) | 39 | 17 | 19 |
| 5.13+ BLE (0x0B22) | 20 | 19 | 17 |
| 5.11 BLE | 19 | not handled by SDL | — |

[SDL-xboxone, xpadneo-events]

- **Paddle bits:** 0x01 = P1 (upper right), 0x02 = P2 (lower right), 0x04 = P3 (upper left), 0x08 = P4
  (lower left). xpadneo maps them to GRIPR, GRIPR2, GRIPL, GRIPL2.
- **If the profile byte is non-zero**, the controller has already remapped the paddles to other buttons,
  and both SDL and xpadneo ignore the raw paddle bits.

**Descriptor oddities xpadneo patches on Linux** (relevant only because they show what is in the wild)
[xpadneo-device]:
- A truncated 306-byte 0x02FD descriptor (the tail with reports 3 and 4 is missing).
- A rewrite of the Elite's Assign Selection nibble into four buttons.
- Trigger usages changed from Brake/Accelerator to Z/Rz.

Roam BT's service sees the raw descriptor, so the profile must cope with the truncated variant: treat a
missing report 3 as "rumble still report 0x03".

### 3.3 Rumble: identical on every Microsoft BT firmware

Output report 0x03, 9 bytes [xpadneo-h, Linux-hid-microsoft, SDL-xboxone]. The descriptor uses the PID
page (usages 0x97, 0x70 ×4, 0x50, 0xA7, 0x7C) in every dump.

| Byte | Field | Notes |
|---|---|---|
| 0 | 0x03 | |
| 1 | enable mask | 0x01 weak (right) motor, 0x02 strong (left), 0x04 right trigger, 0x08 left trigger; 0x0F all |
| 2 | left trigger magnitude | 0–100 |
| 3 | right trigger magnitude | 0–100 |
| 4 | strong magnitude | 0–100 |
| 5 | weak magnitude | 0–100 |
| 6 | sustain / "duration", in 10 ms units | SDL 0xFF, Linux 0xFF, xpadneo 0xFF |
| 7 | release / start delay, 10 ms | 0 |
| 8 | loop count | SDL and xpadneo 0xEB; Linux 0xFF |

- **Scaling:** 16-bit → 0–100 by dividing by 655 (SDL).
- **Trigger rumble over BT:** SDL enables it for any Microsoft VID; xpadneo sends it too.
  **UNCONFIRMED** on original 0x02E0 firmware.
- **Clones:**
  - Some ignore the pulse fields, so stop the motors with zero magnitudes.
  - Some have no trigger motors.
  - Some have the mask bits swapped or reversed (xpadneo quirk flags REVERSE_MASK, SWAPPED_MASK).
- **Pacing:** SDL keeps a 50 ms busy window on BT. xpadneo skips unchanged reports and waits 20 ms after
  each non-HOGP write. Use acknowledged writes for 0x0B22 (Blocker 4).

### 3.4 Battery and init

- **Battery report 0x04:**
  - SDL reads byte 1 bits 0–1 as a level (0 → 10%, 1 → 40%, 2 → 70%, 3 → 100%), and bits 2–3 = 0 as
    USB powered [SDL-xboxone].
  - The descriptors declare it as Battery Strength 0–255 [xpadneo-desc-xb1s-linux].
- **No initialisation** is needed on Bluetooth. Input starts as soon as the HID channel is up
  [SDL-xboxone].

---

## 4. The Xbox → Xbox 360 profile Roam BT needs

### 4.1 Choose the layout from the descriptor, not the PID

Parse the report-1 fields, then:

| Descriptor signature | Layout | Parser |
|---|---|---|
| Triggers declared as GD Z/Rz with 10 bits, and right stick on Rx/Ry | **W** | 16-byte report |
| Triggers on Simulation Brake/Accelerator, and Consumer AC Back present in report 1 | **A** | View from AC Back; Guide from report 2 AC Home or button 13 |
| Brake/Accelerator, no AC Back | **B** | View = button 11, Guide = button 13 |
| Consumer Record present | | Share available |
| Consumer Assign Selection (0x81) and Order Movie (0x85) present | | Elite paddles and profile |

Fall back to the PID table in 3.1 only if descriptor parsing fails. This is the same idea as SDL's Linux
descriptor path [SDL-xboxone].

### 4.2 Mapping table

| 360 output | W (0x02E0 etc.) | A (0x02FD, 0x0B05) | B (0x0B13, 0x0B20, 0x0B22, 0x0B21?) |
|---|---|---|---|
| A / B / X / Y | 14.0 / 14.1 / 14.2 / 14.3 | btn 1 / 2 / 4 / 5 | btn 1 / 2 / 4 / 5 |
| LB / RB | 14.4 / 14.5 | btn 7 / 8 | btn 7 / 8 |
| Back | 14.6 | 16.0 (AC Back) | btn 11 |
| Start | 14.7 | btn 12 | btn 12 |
| Guide | report 2, 1.0 | report 2, 1.0 (or btn 13) | btn 13 |
| LS / RS | 15.0 / 15.1 | btn 14 / 15 | btn 14 / 15 |
| D-pad | hat at 13 | hat at 13 | hat at 13 |
| LX, LY | 1–2, 3–4 | 1–2, 3–4 | 1–2, 3–4 |
| RX, RY | 5–6 (Rx), 7–8 (Ry) | 5–6 (Z), 7–8 (Rz) | 5–6, 7–8 |
| LT, RT | 9–10, 11–12 (10-bit → >>2) | same | same |
| Share | — | — | 16.0 (Series) — no 360 slot |
| Paddles | — | 0x0B05: byte 17 (39-byte) or 33 (55-byte) | 0x0B22: byte 19 |

In all layouts, invert Y on both sticks and convert u16 to s16 by subtracting 32768.

Rumble: 360 output → BT report 0x03 as in 3.3 (Roam BT already does this). For pads without trigger
motors, leave the trigger magnitudes at 0.

### 4.3 Elite paddles, Elite profile button and Series Share: no 360 equivalent

Options, best first:

1. **Respect the controller's own profiles.** When the profile byte is non-zero, the paddles already
   arrive as A, B, X, Y or other buttons, so the 360 path needs nothing. Owners configure this in the Xbox
   Accessories app [xpadneo README, SDL-xboxone].
2. **Companion HID device.** Alongside the virtual 360 pad, present a small vendor or Game Pad HID
   device with 4 paddle buttons and Share.
   - Steam Input and remappers (for example DS4Windows-style tools, reWASD) can bind it.
   - Plain games ignore it.
   - Risk: Steam may show it as a second controller (**UNCONFIRMED**). A vendor usage page (0xFF00) TLC
     avoids game-controller enumeration.
3. **User mapping.** Mirror a paddle onto an existing 360 button (for example P1 = A).
4. **Future family profile: present the Elite as a wired Elite 2 (045E:0B00, GIP).**
   - Windows' `xboxgip` driver binds and creates the `HID\VID_045E&PID_0B00&IG_00` child that
     `xinputhid` filters (this PC's INF).
   - Steam and SDL read Elite paddles from the GIP report: SDL documents 46/47-byte 5.x reports with
     paddles at byte 18 or 14 [SDL-xboxone].
   - Large job: it needs USB vendor-class GIP emulation and the GIP handshake. **UNCONFIRMED** whether
     xboxgip accepts a USB/IP device.

---

## 5. Generic and third-party Bluetooth gamepads

### 5.1 Identification table

| Pad / mode | BT VID:PID | Protocol over BT | Roam BT handling | Source |
|---|---|---|---|---|
| 8BitDo (Pro 2, SN30 Pro+, …) **X-input** mode | 045E:02E0 | Xbox One S layout W | Xbox profile | [xpadneo-desc-8bitdo] |
| 8BitDo **Switch** mode | 057E:2009 | Switch Pro protocol | Nintendo profile (see controllers-nintendo.md) | [controlchecker] |
| 8BitDo **D-input** mode, Pro 2 | 2DC8:6006 (USB 2DC8:6003) | generic HID; SDL HIDAPI 8BitDo driver | generic or 8BitDo profile | [controlchecker, SDL-usbids, GCDB] |
| 8BitDo D-input, other models | SN30 Pro 2DC8:6101, SN30 Pro+ 2DC8:6102, SF30 Pro 2DC8:6100, Ultimate (BT) 2DC8:3012 or 3013, Ultimate 2 2DC8:6012, Ultimate 2C 2DC8:301B, Pro 3 2DC8:6009, Ultimate 3 2DC8:901B | generic HID | generic | [GCDB, SDL-usbids, nondebug] |
| 8BitDo **macOS** mode | **UNCONFIRMED** | — | — | no source found |
| GameSir (global firmware, e.g. Nova 2 Lite) | VID 0x3537 (e.g. 3537:1046 family) | DInput-style HID | generic | [xpadneo README, GCDB] |
| GameSir (Chinese firmware) / T4 Nova Lite | 045E:02E0 / 045E:0B13 clones | Xbox layouts | Xbox profile with clone quirks | [xpadneo-quirks] |
| GameSir G4s | 05AC:022D (Apple VID) | HID | generic | [GCDB] |
| Google Stadia (after the BT-mode update) | 18D1:9400 | **BLE only** (Wi-Fi disabled) | generic or Stadia profile | [Google-support, Chrome-blog, SDL-stadia] |
| Amazon Luna | **0171:0419** (USB 1949:0419) | Xbox-like report 1 | Xbox-like profile | [GCDB, SDL-luna] |
| PowerA | Mostly wired, or proprietary 2.4 GHz for Xbox. MOGA BT HID pads (20D6:6271 "MogaProHid") | HID | generic | [nondebug]; **UNCONFIRMED** for current models |
| Apple MFi-style pads | vary | HID; MFi authentication only matters to iOS | generic | **UNCONFIRMED** (no source found) |

#### 8BitDo D-input (SDL "enhanced" mode)

- SDL reads **feature report 0x06** with GET_REPORT. Any reply unlocks the enhanced report, which over BT
  is ID 0x01:
  - Byte 1: hat, 0–7.
  - Bytes 2–5: sticks, 8-bit, 0x7F = centre.
  - Byte 6: RT. Byte 7: LT.
  - Byte 8: 0x01 South, 0x02 East, 0x08 West, 0x10 North, 0x40 LB, 0x80 RB.
  - Byte 9: 0x04 Back, 0x08 Start, 0x10 Guide, 0x20 LS, 0x40 RS.
  - Byte 14: battery.
  - Bytes 15–26: IMU.
- Without a reply, the pad uses report ID 0x03 (basic) [SDL-8bitdo].
- Rumble: output `05 low high leftTrig rightTrig`.
- **With passthrough and no GET_REPORT, SDL on Windows gets no reply, so no gyro or rumble, but basic
  input works** (**UNCONFIRMED** fallback behaviour on Windows).

#### Stadia

- Input report 0x03, 10 bytes (11 bytes after the January 2021 firmware):
  - Byte 1: hat, 0–7.
  - Byte 2: 0x01 Capture, 0x02 Assistant, 0x10 Guide, 0x20 Start, 0x40 Back, 0x80 RS.
  - Byte 3: 0x01 LS, 0x02 RB, 0x04 LB, 0x08 Y, 0x10 X, 0x20 B, 0x40 A.
  - Bytes 4–7: sticks, u8, 0x80 = centre.
  - Bytes 8–9: LT, RT.

  [SDL-stadia]
- Rumble: output 0x05 = strong u16, weak u16 [SDL-stadia, Linux-hid-stadiaff].
- **UNCONFIRMED:** the BLE descriptor's usages (whether Assistant and Capture are Consumer usages).
  Chrome exposes them only through WebHID, which suggests they are outside the standard gamepad
  [Chrome-blog].

#### Luna BT

- Report 0x01:
  - Sticks: high bytes at 2, 4, 6, 8.
  - Triggers: 10-bit at 9–10 and 11–12.
  - Hat: byte 13, 1 = Up.
  - Byte 14: 0x01 A, 0x02 B, 0x08 X, 0x10 Y, 0x40 LB, 0x80 RB.
  - Byte 15: 0x08 Start, 0x20 LS, 0x40 RS.
  - Byte 16: 0x01 Back, 0x02 Luna/Mic.
- Report 0x02 = Guide. Report 0x04 = battery.
- Rumble = the Xbox BT report 0x03, so the button bits match Xbox layout B.
- SDL distinguishes USB from BT by report length (10 bytes = USB), so passthrough of BT reports still
  parses correctly [SDL-luna].

#### "Android standard" pads

There is no formal Google spec in the sources found. In practice, Android pads use the Linux mapping:
- Game Pad TLC.
- Button usages 1–15 in `BTN_GAMEPAD` order (the table in 3.2).
- X/Y left stick, Z/Rz right stick.
- Simulation Brake/Accelerator (Linux `ABS_BRAKE`/`ABS_GAS`) or Rx/Ry triggers.
- Hat.
- Consumer AC Back (`KEY_BACK`), AC Home (`KEY_HOMEPAGE`), Record (`KEY_RECORD`).

[Linux-hid-input] The Xbox layouts A and B are exactly this shape. **UNCONFIRMED** as a cross-vendor
convention.

### 5.2 What Windows does with a generic HID gamepad (passthrough)

- **Enumeration.**
  - The HID class driver exposes each top-level collection (TLC).
  - DirectInput, WinMM and Windows.Gaming.Input `RawGameController` treat Generic Desktop **Joystick
    (0x04)** and **Game Pad (0x05)** TLCs as game controllers.
  - A Consumer Control TLC becomes a system media-key device. If a pad puts AC Home or AC Back in a
    separate Consumer TLC, Windows may act on them (for example, open the browser home page)
    (**UNCONFIRMED**; check each descriptor).
- **Axes (DirectInput).**
  - X, Y, Z, Rx, Ry, Rz, Slider and Dial (Slider and Dial both → slider) and Wheel (→ Z).
  - Simulation usages: Steering → X, **Accelerator → Y, Brake → Rz**, Rudder → Rz, Throttle → slider
    [MS-axis].
  - The table is from a legacy (Windows 2000) page. Present-day behaviour matches Roam BT's observation:
    Brake and Accelerator are dropped when Y and Rz are already taken. **UNCONFIRMED** as a documented
    rule.
- **Hat:** Hat switch → POV (DirectInput supports up to 4 POVs).
- **Buttons:**
  - DirectInput `DIJOYSTATE2` has 128 buttons. WinMM `joyGetPosEx` and the Game Controllers control
    panel show 32.
  - Consumer-page usages inside a gamepad TLC are not exposed as DirectInput buttons (**UNCONFIRMED**).
- **XInput: nothing.** XInput sees only XUSB devices (xusb22) and devices filtered by `xinputhid`. This
  PC's `xinputhid.inf` covers only Microsoft's own BT and GIP hardware IDs (Blocker 1). **XInput-only
  games see a passthrough pad as nothing.** That is the main reason to convert to 360 by default.

### 5.3 SDL / Steam Input and the GUID question

**SDL joystick GUID** (16 bytes) [SDL-joystick]:

| Bytes | Field |
|---|---|
| 0–1 | bus, LE: 0x0003 USB, 0x0005 Bluetooth (from database prefixes `03000000…`, `05000000…`) |
| 2–3 | CRC16 of the name |
| 4–5 | VID |
| 6–7 | 0 |
| 8–9 | PID |
| 10–11 | 0 |
| 12–13 | version |
| 14 | driver signature: `'h'` HIDAPI, `'x'` XInput, `'v'` virtual, 0 otherwise |
| 15 | driver data |

**Mapping lookup** [SDL-gamepad]:
- Database GUIDs never contain a CRC, and the lookup clears the device CRC before comparing. A `crc:`
  field, if present, must match.
- Order: exact version, then version ignored (when VID and PID are non-zero).
- **The bus is compared.** Cross-bus retries exist only for:
  - **IOKit/DirectInput:** a Bluetooth device retries with the USB GUID.
  - **Android:** the reverse.
- SDL's HIDAPI and XInput devices get generated or built-in mappings and do not use the database.

**Implication for Roam BT passthrough on Windows:**
- The virtual device is bus USB with the original VID/PID.
- The Windows section of SDL_GameControllerDB uses bus `03` even for Bluetooth pads. Examples:
  `03000000c82d00000660…` (8BitDo Pro 2, 2DC8:6006), `03000000d11800000094…` (Stadia),
  `03000000710100001904…` (Luna 0171:0419) [GCDB].
- **So the Bluetooth pad's Windows database entry will match the virtual USB device.**
- Version mismatches are absorbed by the version-ignoring fallback.
- Use the Bluetooth device name as the USB product string to keep the CRC the same. This only matters for
  the rare entries with `crc:`.

**SDL HIDAPI drivers pick a protocol by VID/PID, and some also by bus.**

| Driver | Bus-sensitive? | Consequence |
|---|---|---|
| Xbox One | Yes: BT parser only when `is_bluetooth` | A USB-presented 045E:0B13 would go to the GIP parser and misparse. Another reason never to pass Xbox BT through (**UNCONFIRMED** whether that driver is enabled by default on Windows) |
| Steam | Yes: requires interface 2 for non-BT | See 1.6 |
| Luna | No: picks the format by report length | Passthrough parses correctly |
| Stadia | No | Passthrough parses correctly |
| 8BitDo | No, except IMU rate | Passthrough works |

**Steam Input.**
- Steam recognises first-party families (Xbox, PlayStation, Switch, Steam) natively by VID/PID.
- For generic pads it uses SDL-style mappings. A user's binding from Big Picture's controller setup is
  stored as an SDL mapping string `SDL_GamepadBind` in Steam's `config/config.vdf`, keyed by the SDL GUID
  [GCDB README via search results].
- Steam's built-in mapping set for generic pads is **UNCONFIRMED**.
- A converted 360 pad is seen by Steam as an XInput controller: full support, no mapping needed.

---

## 6. Rumble and pacing cheat sheet

| Device | Output | Format | Pacing |
|---|---|---|---|
| Xbox (all BT) | 0x03 | `03 mask LT RT strong weak sustain release loop`, magnitudes 0–100 | about 50 ms between changes; acknowledged writes on BLE Elite |
| Steam 2015 | feature 0x8F | per-pad pulse `pad, dur, interval, count, gain` | Linux 20 Hz |
| Steam 2026 | 0x80 | `80 type intensity lSpeed lGain rSpeed rGain` | resend every 40 ms; device stops after about 50 ms |
| Stadia | 0x05 | `05 strong(u16) weak(u16)` | — |
| Luna BT | 0x03 | same as Xbox | macOS blocks; Windows fine per SDL |
| 8BitDo enhanced | 0x05 | `05 low high lt rt` | — |

---

## 7. Recommendation: passthrough or convert, and gamepad detection

### 7.1 Is it a gamepad? Descriptor heuristic

Walk the report descriptor:

1. Find the application collections. Candidate = Usage Page 0x01 with Usage **0x05 Game Pad** or
   **0x04 Joystick** (also accept 0x08 Multi-axis Controller as "joystick-like").
2. In the candidate collection's input reports, count:
   - GD X/Y (stick 1).
   - A second pair: Z+Rz or Rx+Ry with ≥ 8 bits (stick 2).
   - Triggers: Simulation Brake/Accelerator, or a remaining Z/Rz/Rx/Ry pair, or 8–10-bit values.
   - Hat switch (0x39).
   - Button usage count.
3. **"Standard gamepad"** = Game Pad or Joystick TLC, stick 1, stick 2, hat (or four D-pad buttons),
   at least 10 buttons, and **no** Steering, Rudder, Throttle, Slider or Dial.
4. **Wheel** = Steering present, or X only plus Accelerator/Brake. **Flight stick** = Joystick TLC with
   Rudder, Throttle, Slider or Dial, or no second stick. **Arcade stick** = no analog sticks. All of these
   are **passthrough**.

### 7.2 Default policy

| Case | Default |
|---|---|
| Known family by VID/PID (Xbox, Luna, Steam, Sony, Nintendo, 8BitDo X-input spoofing 045E:02E0) | That family's converter (Xbox → 360) |
| Standard gamepad, unknown family | **Convert to 360** using the "Android standard" semantics (button n = `BTN_GAMEPAD + n − 1`; X/Y, Z/Rz or Rx/Ry sticks; Brake/Accel or the remaining pair as triggers; hat → D-pad; Consumer AC Back/AC Home → Back/Guide) |
| Standard gamepad whose buttons do not follow that order (many DInput-mode pads number buttons differently; for example 8BitDo D-input and GameSir 0x3537 are **UNCONFIRMED**) | Convert, using a per-VID/PID table. Offer a one-time "press A, B, X, Y…" mapping wizard in the service |
| Wheels, flight sticks, arcade sticks, pads with more than 15 meaningful buttons, anything not matching 7.1 | **Passthrough** |
| User override | Per-device toggle: passthrough / 360 / family profile. **Never present both at once**: Steam and SDL would see double input |

**Why convert by default:**
- XInput-only games see nothing from passthrough.
- DirectInput drops Brake/Accelerator triggers on the common descriptor.
- Steam handles a 360 pad perfectly.

**Why passthrough stays available:**
- Non-gamepad devices.
- Extra buttons and gyro that 360 cannot carry.
- Steam users whose pad has a good GameControllerDB entry: the GUID matches (5.3), so Steam Input gives
  full remapping.

**Optional improvement.** The service could embed SDL_GameControllerDB's Windows section and turn an
entry into a 360 mapping. This needs SDL's Windows button and axis index order to be reproduced exactly.
**UNCONFIRMED**: how SDL's DirectInput/RawInput backend orders HID objects was not researched.

---

## 8. Sources

Tags used above. GitHub `main`/`master` links were fetched 2026-12-15. For stable permalinks, replace the
branch with a commit hash (press `y` on GitHub).

- **[SDL-steam]** SDL `src/joystick/hidapi/SDL_hidapi_steam.c`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_steam.c
- **[SDL-consts]** SDL `src/joystick/hidapi/steam/controller_constants.h`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/steam/controller_constants.h
- **[SDL-structs]** SDL `src/joystick/hidapi/steam/controller_structs.h`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/steam/controller_structs.h
- **[SDL-triton]** SDL `src/joystick/hidapi/SDL_hidapi_steam_triton.c`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_steam_triton.c
- **[SDL-hid.m]** SDL `src/hidapi/ios/hid.m` (CoreBluetooth backend, Valve GATT UUIDs):
  https://github.com/libsdl-org/SDL/blob/main/src/hidapi/ios/hid.m
- **[SDL-xboxone]** SDL `src/joystick/hidapi/SDL_hidapi_xboxone.c`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/hidapi/SDL_hidapi_xboxone.c
- **[SDL-8bitdo]**, **[SDL-stadia]**, **[SDL-luna]** SDL `src/joystick/hidapi/SDL_hidapi_8bitdo.c`,
  `SDL_hidapi_stadia.c`, `SDL_hidapi_luna.c`, in the same directory.
- **[SDL-usbids]** SDL `src/joystick/usb_ids.h`:
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/usb_ids.h
- **[SDL-joystick]** SDL `src/joystick/SDL_joystick.c` (GUID layout, `SDL_IsJoystickBluetoothXboxOne`):
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_joystick.c
- **[SDL-gamepad]** SDL `src/joystick/SDL_gamepad.c` (mapping lookup):
  https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_gamepad.c
- **[Linux-hid-steam]** https://github.com/torvalds/linux/blob/master/drivers/hid/hid-steam.c
- **[Linux-hid-ids]** https://github.com/torvalds/linux/blob/master/drivers/hid/hid-ids.h
- **[Linux-hid-microsoft]** https://github.com/torvalds/linux/blob/master/drivers/hid/hid-microsoft.c
- **[Linux-hid-input]** https://github.com/torvalds/linux/blob/master/drivers/hid/hid-input.c
- **[Linux-hid-stadiaff]** https://github.com/torvalds/linux/blob/master/drivers/hid/hid-google-stadiaff.c
- **[xpadneo-core]**, **[xpadneo-quirks]**, **[xpadneo-device]**, **[xpadneo-events]**, **[xpadneo-h]**
  xpadneo `hid-xpadneo/src/xpadneo/{core.c,quirks.c,device.c,events.c,xpadneo.h}` (also `rumble.c`):
  https://github.com/atar-axis/xpadneo/tree/master/hid-xpadneo/src/xpadneo
- **[xpadneo-desc-*]** xpadneo descriptor dumps `docs/descriptors/`:
  - `xb1s_windows.md` (layout W)
  - `xb1s_linux.md` (layout A)
  - `xbe2_linux.md` (0x0B05)
  - `xbe2_ble.md` (0x0B22, firmware 5.23)
  - `xbxs.md` (0x0B13)
  - `8bitso_sn30_windows.md` (8BitDo X-input = 045E:02E0)

  https://github.com/atar-axis/xpadneo/tree/master/docs/descriptors
- **[xpadneo README]** https://github.com/atar-axis/xpadneo/blob/master/docs/README.md
- **[gist-BLE]** Steam Controller BLE GATT notes (incomplete, partly guessed by its author):
  https://gist.github.com/tiehichi/aa714f976fab5f608996dc2a27ba94b3
- **[Valve-FAQ]** Steam Controller BLE firmware FAQ:
  https://help.steampowered.com/en/faqs/view/1796-5FC3-88B3-C85F
- **[MS-axis]** Microsoft, "Axis Selection" (legacy DirectInput HID axis mapping):
  https://learn.microsoft.com/en-us/previous-versions/windows/hardware/hid/axis-selection
- **[xinputhid.inf]** `C:\Windows\INF\xinputhid.inf` on the owner's PC (Windows 11 build 26300), read-only
  inspection: hardware ID list as quoted in Blocker 1 and 3.1.
- **[GCDB]** SDL_GameControllerDB:
  https://github.com/mdqinc/SDL_GameControllerDB/blob/master/gamecontrollerdb.txt
- **[nondebug]** Gamepad VID/PID list: https://gist.github.com/nondebug/aec93dff7f0f1969f4cc2291b24a3171
- **[controlchecker]** 8BitDo mode IDs (single unverified test page):
  https://controlchecker.com/8bitdo-controller-test/
- **[Google-support]** Stadia Bluetooth mode: https://support.google.com/stadia/answer/13067284
- **[Chrome-blog]** Stadia and WebHID (VID 18D1, PID 9400):
  https://developer.chrome.com/blog/talking-to-the-stadia-controller-with-webhid/
- **[PCGamer]**, **[Destructoid]** Steam Controller 2026:
  - https://www.pcgamer.com/au/hardware/controllers/steam-controller-specs-availability-hands-on/
  - https://www.destructoid.com/steam-controller-launches-in-may-with-a-huge-host-of-specs-and-features/

### Where sources disagree

- **Elite 2 firmware 4.8 report size:** SDL's comment says 33 bytes. SDL's code and the xpadneo descriptor
  say 39.
- **Elite 2 BLE 5.11 report size:** 19 bytes, which SDL does not handle for paddles. 5.13+ is 20 bytes.
- **0x02FD descriptor:** one xpadneo dump shows the layout-W ("Windows") descriptor and another shows
  layout A. What makes the controller pick one is **UNCONFIRMED**.
- **Xbox Guide on 0x02FD:** report 2 AC Home, or button 13. Handle both.
- **Rumble loop byte:** SDL and xpadneo send 0xEB; Linux `hid-microsoft` sends 0xFF. Both work.
- **2026 lizard watchdog:** SDL resends every 3 s; Linux disables the watchdog with setting 71. Do both.
- **8BitDo SN30 Pro+:** Linux lists it as 2DC8:02E0 in `hid-microsoft` (rumble quirk). xpadneo's dump shows
  045E:02E0. Firmware versions probably differ (**UNCONFIRMED**).
