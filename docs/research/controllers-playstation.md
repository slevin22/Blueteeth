# PlayStation controllers: reference for Roam BT family profiles

Researched 2026-12-15. Covers DualShock 3 / Sixaxis, DualShock 4 v1/v2, DualSense, DualSense Edge.
Everything here comes from public source code and dumps. Each fact names its source (short tags,
full permalinks in section 9). **UNCONFIRMED** marks anything no source confirmed.
psdevwiki.com and controllers.fandom.com (Nielk1's wiki) returned HTTP 403/402 to automated fetches,
so nothing here was taken from them directly.

Byte offsets are 0-based and **include the report ID byte** at offset 0, unless a table says otherwise.
"BT" means the report as Roam BT's node forwards it: 0xA1/0xA2 HIDP header removed, report ID first.

---

## 0. Summary

### What each controller needs, easiest first

| # | Controller | Difficulty | Core work | Needs GET_REPORT from the BT device? |
|---|---|---|---|---|
| 1 | **DualShock 4 v1/v2** | Easiest | Send one BT output report 0x11 to switch the pad to full reports. Input: BT 0x11 to USB 0x01 (the payload moves 2 bytes earlier, then cut 4 touch frames to 3). Output: USB 0x05 to BT 0x11 (the payload moves 2 bytes later, add the hw_control byte, add CRC32). Answer feature reads 0x02, 0x12 and 0xA3 locally. | **Recommended** for real IMU calibration (BT 0x05, reordered into USB 0x02). Can be synthesized: gyro still works, only slightly off. |
| 2 | **DualSense** | Moderate | Send one BT output report 0x31 to switch to full reports. Input: BT 0x31 to USB 0x01 (the payload moves 1 byte earlier). Output: USB 0x02 to BT 0x31 (the payload moves 2 bytes later, add seq/tag header, add CRC32). Answer 0x05, 0x09 and 0x20 locally. Re-apply the lightbar after the BT connect animation ends. Don't present audio (needs USB isochronous audio, not feasible over this link). | **Strongly recommended**: 0x20 firmware info decides which rumble flag works (old firmware does not honour the "v2" rumble flag that SDL/Steam send). 0x05 calibration for gyro accuracy. |
| 3 | **DualSense Edge** | Moderate+ | Same as DualSense with PID 0x0DF2. Adds 4 extra buttons. USB polling should be 1 ms (SDL assumes 1000 Hz). Edge-specific profile feature reports are undocumented (**UNCONFIRMED**). | Same as DualSense. |
| 4 | **DualShock 3 / Sixaxis** | Hardest | Pairing must be done over a USB cable (write the host BD_ADDR with feature 0xF5). BT link has no authentication or encryption, so BTstack's security level must allow that. Host must send SET_REPORT feature 0xF4 to start reports. Outputs go as SET_REPORT on the control channel. Report format is identical on USB and BT, so no conversion. **But Windows has no driver that makes a wired DS3 useful** (see 6.1). | No (MAC is known to the host. 0xF2/0xF5 can be answered locally). |

### Blockers and decisions for the owner

1. **GET_REPORT (feature read) from the BT device is missing from Roam BT.** BTstack already has it
   (`hid_host_send_get_report`, result in `HID_SUBEVENT_GET_REPORT_RESPONSE`; [BTstack-hid_host.h] L259).
   The tunnel needs a request/response pair. Where it matters:
   - DS4: BT feature 0x05 (41 bytes, CRC) gives the real IMU calibration, served to Windows as USB 0x02.
     Optional: 0xA3 firmware info.
   - DualSense/Edge: 0x20 firmware info (to pick the correct rumble flag), 0x05 calibration, optionally
     0x09 pairing info.
   - Not needed for: switching DS4/DS5 to full reports (an output report does it), MAC address
     (BTstack knows it), DS3 (nothing needs it).
   - Fallback without GET_REPORT: synthesize "ideal" calibration (section 3.6) and assume
     current DualSense firmware. Gyro works, slightly off scale. Rumble may fail on DualSense
     firmware older than about 2021.
2. **DS3 pairing** needs a USB cable and something that runs as a USB *host* to the DS3 and writes feature
   0xF5 = Pico's BD_ADDR. The Pico is a USB device, not a host. Options: a Windows-side helper (hidapi
   `HidD_SetFeature` 0xF5 on the cabled DS3, as SixaxisPairTool does; whether Windows' in-box HID stack
   allows this without a custom driver is **UNCONFIRMED**), or a PIO-USB host port on the Pico
   (large work). After pairing, the DS3 connects *to* the Pico by itself.
3. **DS3 family profile target.** Presenting a wired DS3 (054C:0268) to Windows gives an HID device
   that Windows, SDL (HIDAPI PS3 driver is off by default on Windows) and most games cannot use without
   third-party DsHidMini or Sony's sixaxis.sys. **Recommendation: present DS3 as a DualShock 4 (or as the
   existing Xbox 360 profile)**, or ask the owner. Section 6.1.
4. **DualSense audio, headset and audio-haptics** need the USB Audio Class interfaces (4-channel 48 kHz
   isochronous out, 2-channel in). The BT side uses report IDs 0x32 to 0x39 with an undocumented
   audio format. **Not feasible for v1.** Present the HID interface only. Rumble emulation and
   adaptive triggers work over HID. True "audio haptics" in PC games is officially wired-USB-only anyway.
5. **Pairing-changing feature writes from Windows tools must be dropped, not forwarded.** These are
   DS4 0x13/0x14, DualSense 0x0A, DS3 0xF5. Forwarding them would re-pair the real controller to another
   host.

---

## 1. Identity

| Controller | BT transport | BT VID:PID (SDP Device ID / HID) | USB VID:PID | Source |
|---|---|---|---|---|
| DualShock 3 / Sixaxis | Classic (BR/EDR), **no SSP, no link key, no encryption** | 054C:0268 | 054C:0268 | [Linux-sony] table, [SDL-usb_ids] `USB_PRODUCT_SONY_DS3`, [BlueZ-sixaxis] |
| DualShock 4 v1 (CUH-ZCT1) | Classic | 054C:05C4 | 054C:05C4 | [Linux-ps] `ps_devices[]` lists the same PID for BT and USB |
| DualShock 4 v2 (CUH-ZCT2) | Classic | 054C:09CC | 054C:09CC | [Linux-ps], [SDL-usb_ids] `USB_PRODUCT_SONY_DS4_SLIM` |
| Sony DS4 USB wireless adapter (CUH-ZWA1) | n/a (USB dongle) | n/a | 054C:0BA0 | [Linux-ps], [SDL-usb_ids] |
| DualSense (CFI-ZCT1) | Classic | 054C:0CE6 | 054C:0CE6 | [Linux-ps], [SDL-usb_ids] |
| DualSense Edge (CFI-ZCP1) | Classic | 054C:0DF2 | 054C:0DF2 | [Linux-ps] (`..._CONTROLLER_2`), [SDL-usb_ids] `USB_PRODUCT_SONY_DS5_EDGE` |

Others worth knowing (not researched deeply):
- **DS4 "Strikepad"** 054C:05C5 ([SDL-usb_ids]). SDL treats it as a DS4.
- **Third-party DS4/DS5-compatible pads** (Razer Raiju, Nacon Revolution, Hori, PDP Victrix, etc.). SDL
  identifies non-Sony VIDs by reading **feature 0x03**: 48 bytes, `data[2]==0x27`, a capability bitmask at
  `data[4]` and the device type at `data[5]` ([SDL-ps4] `HIDAPI_DriverPS4_IsSupportedDevice`/`InitDevice`;
  the same pattern is in [SDL-ps5]). GP2040-CE answers 0x03 with this "definition" report
  ([GP2040-PS4Driver]). For *Sony* VIDs SDL never reads 0x03. Many cheap BT "DS4 clones" never switch
  to 0x11 and only send the 10-byte 0x01 report; [Linux-ps] handles that. Clones may also not
  answer feature reads.
- **DS3 clones** (ShanWan 2563:0523, Gasia, etc.) have BT and USB quirks. Some need output reports on the
  interrupt channel and rumble forever after a 1-byte USB output ([Linux-sony], [SDL-ps3]).
- **PS Access controller**: Sony VID, PID believed to be 0x0E5F. It is not in the current [Linux-ps] or
  [SDL-usb_ids] (**UNCONFIRMED**). Out of scope.
- **PS Move / Navigation controller**: handled by [Linux-sony] with DS3-style protocol. Out of scope.

bcdDevice: DualSense 0x0100 ([dogtopus-gist] lsusb). DS4 v2 0x0100 ([dsremap]). DS4 v1 and DS3:
**UNCONFIRMED** (no source). No PC software found that checks bcdDevice. Mirror 0x0100.

USB strings: DualSense iManufacturer "Sony Interactive Entertainment", iProduct "Wireless Controller", no serial
string ([dogtopus-gist]). SDL renames Sony devices itself ("PS4 Controller", "DualSense Edge Wireless
Controller"). DS4: "Sony Computer Entertainment" / "Wireless Controller" is commonly reported (**UNCONFIRMED**,
no dump fetched).

---

## 2. CRC32 rules (DS4 and DualSense, Bluetooth only)

Algorithm: standard reflected CRC-32 (poly 0xEDB88320, init 0xFFFFFFFF, final XOR 0xFFFFFFFF, i.e. zlib
`crc32`). It is computed over **one seed byte (the HIDP transaction header) followed by the report bytes
starting at the report ID**, excluding the last 4 bytes. The result is stored **little-endian** in the last 4 bytes.
USB reports carry no CRC.

| Direction | HIDP header = seed | Used for | Source |
|---|---|---|---|
| Device to host input (DATA \| Input) | **0xA1** | DS4 0x11 to 0x19, DualSense 0x31 to 0x39 input | [Linux-ps] `PS_INPUT_CRC32_SEED`, [SDL-ps4] `VerifyCRC` |
| Host to device output on interrupt channel (DATA \| Output) | **0xA2** | DS4 0x11, DualSense 0x31 output | [Linux-ps] `PS_OUTPUT_CRC32_SEED`, [SDL-ps4]/[SDL-ps5], [DS4Windows-DualSense], [BlueRetro-ps] (it CRCs the real header byte) |
| GET_REPORT feature reply (DATA \| Feature) | **0xA3** | DS4 BT 0x05, DualSense 0x05/0x09/0x20 over BT | [Linux-ps] `PS_FEATURE_CRC32_SEED`, [DS4Windows-DS4] |
| SET_REPORT feature (SET_REPORT \| Feature) | **0x53** | DualSense 0x08 (BT power-off) over BT | [dualsensectl] `PS_FEATURE_CRC32_SEED 0x53` |
| SET_REPORT output on control channel | 0x52 by analogy | not used by any source | **UNCONFIRMED**. Send outputs on the interrupt channel instead. |

Notes:
- DS4 feature 0xA3 (firmware info) has **no CRC** even over BT ([Linux-ps] comment in
  `dualshock4_get_firmware_info`).
- Roam BT forwards BT input with the 0xA1 header stripped. To verify a CRC, the service (or node)
  uses the constant 0xA1 as seed. Verifying is optional but cheap. [SDL-ps4] tolerates the occasional
  bad CRC. [Linux-ps] drops bad reports.
- With BTstack, `hid_host_send_report(cid, report_id, data, len)` sends DATA|Output (0xA2) on the
  interrupt channel. That matches the 0xA2 seed. ([BTstack-hid_host.h] L269).

---

## 3. DualShock 4 (v1 and v2)

v1 and v2 use the same BT and USB protocol in every source. Differences:
- PID (05C4 vs 09CC).
- USB report descriptor details. Both are 507 bytes: [hid-tools] v1 and [dsremap] 09CC.
- v2 can carry HID over the USB cable while BT is off (not relevant here).
- DS4Windows flips the yaw-gyro calibration sign on **v1 over BT** (`fixupInvertedGyroAxis` for 0x5C4,
  [DS4Windows-DS4] L833). This suggests some v1 units report an inverted yaw calibration over BT.
  Apply the same fix when building USB 0x02 from BT 0x05 (**UNCONFIRMED** how common).

### 3.1 Bluetooth connection and initialisation

- Pairing: standard Classic HID pairing. Hold Share+PS until the lightbar double-flashes. The DS4 then
  reconnects (pages) to the last host. Nothing special for BTstack beyond a normal bonded HID host
  (**UNCONFIRMED**: SSP/IO-capability details not found in sources; works with BlueZ and BlueRetro).
- BlueZ also supports "cable pairing": host reads USB feature 0x12 and writes 0x13 with the host address and a
  16-byte link key ([BlueZ-sixaxis] `ds4_set_central_bdaddr`). This is irrelevant to Roam BT (no USB host).
- After connecting, the DS4 sends **reduced report 0x01** (10 bytes: ID + LX, LY, RX, RY, 3 button bytes,
  L2, R2) ([Linux-ps] `DS4_INPUT_REPORT_BT_MINIMAL_SIZE 10`).
- **Switch to the full 0x11 report** in either of these ways:
  - Send any output report 0x11 on the interrupt channel. [SDL-ps4] warns that an effects packet
    puts the controller into enhanced mode. [BlueRetro-ps] `bt_hid_ps_init` sends 0x11 with
    `conf0=0xC0`, `conf1=0x07` and then watches for 0x11 input. **This needs no GET_REPORT, so use it.**
  - Or GET_REPORT feature 0x02 or 0x05. [SDL-ps4] comment: "this report switches them into advanced report
    mode". [dsremap]: "Over Bluetooth, requesting [0x02] changes the input report from 0x01 to 0x11".
- Once switched, input arrives as 0x11 (78 bytes) about every 4 ms with Linux's default poll setting. The rate is set
  by `hw_control` bits in the output report (3.4).

### 3.2 Input: common block (32 bytes)

The DS4 has a 32-byte "common" block (layout identical in [Linux-ps] `dualshock4_input_report_common` and
[SDL-ps4] `PS4StatePacket_t`). **USB offsets** below. BT 0x11 offset = USB offset + 2.

| USB off | BT 0x11 off | Field |
|---|---|---|
| 0 | 0 | Report ID: USB 0x01 / BT 0x11 |
| - | 1 | BT only. Bit 7 (0x80) = "HID data present" ([SDL-ps4] checks `data[1] & 0x80`). Bit 6 (0x40) = CRC present. Low bits = poll interval (mirrors hw_control, **UNCONFIRMED**). |
| - | 2 | BT only. Reserved / audio-related (**UNCONFIRMED**) |
| 1 | 3 | Left stick X (0 = left, 0x80 centre, 0xFF right) |
| 2 | 4 | Left stick Y (0 = up) |
| 3 | 5 | Right stick X |
| 4 | 6 | Right stick Y |
| 5 | 7 | bits 0-3: hat (0=N,1=NE,2=E,3=SE,4=S,5=SW,6=W,7=NW,8=released). 0x10 Square, 0x20 Cross, 0x40 Circle, 0x80 Triangle |
| 6 | 8 | 0x01 L1, 0x02 R1, 0x04 L2 (digital), 0x08 R2 (digital), 0x10 Share, 0x20 Options, 0x40 L3, 0x80 R3 |
| 7 | 9 | 0x01 PS, 0x02 Touchpad click, bits 2-7: 6-bit frame counter |
| 8 | 10 | L2 analog 0-255 |
| 9 | 11 | R2 analog 0-255 |
| 10-11 | 12-13 | Sensor timestamp, le16, units of 16/3 us (5.33 us), wraps ([Linux-ps]) |
| 12 | 14 | Sensor temperature ([Linux-ps]) |
| 13-18 | 15-20 | Gyro X, Y, Z: le16 signed (pitch, yaw, roll) |
| 19-24 | 21-26 | Accel X, Y, Z: le16 signed |
| 25-29 | 27-31 | Reserved (5). Extension data. |
| 30 | 32 | status0: bits 0-3 battery level (0-10 = ×10%; 11 = full when cable bit set; 14/15 = errors). 0x10 = cable/USB power connected ([Linux-ps], [SDL-ps4]). 0x20 headphones, 0x40 mic, 0x80 extension per community docs (**UNCONFIRMED**). |
| 31 | 33 | status1: **bit 2 (0x04) = "dongle: controller disconnected"**. Must be 0 on the virtual USB device, or [SDL-ps4] `IsPacketValid` discards every 64-byte report (it checks `data[31] & 0x04`). |
| 32 | 34 | Reserved |

### 3.3 Input: touch section and full report sizes

| | USB report 0x01 (64 bytes) | BT report 0x11 (78 bytes) |
|---|---|---|
| Common block | 1-32 | 3-34 |
| `num_touch_reports` | 33 | 35 |
| Touch frames (9 bytes each) | 3 frames at 34, 43, 52 | 4 frames at 36, 45, 54, 63 |
| Padding | 61-63 | 72-73 |
| CRC32 (le, seed 0xA1) | none | 74-77 |

Touch frame (9 bytes, [Linux-ps] `dualshock4_touch_report`):
- byte 0: frame timestamp/counter.
- then 2 points × 4 bytes. Point byte 0: bit 7 = **1 means not touching**, bits 0-6 = touch tracking ID.
  Byte 1: X low 8 bits. Byte 2: low nibble X bits 8-11, high nibble Y bits 0-3. Byte 3: Y bits 4-11.
- Range: 1920 × 942 ([Linux-ps] `DS4_TOUCHPAD_WIDTH/HEIGHT`. GP2040-CE uses 943 as the max, [GP2040-PS4Desc]).

Other BT input IDs 0x12 to 0x19 are the same data plus audio payload. They are bigger and only appear when audio is
enabled (sizes in the BT descriptor: 0x12 = 142 bytes, up to 0x19 = 547 bytes, [hid-tools] PS4ControllerBluetooth).
[SDL-ps4] parses all of 0x11-0x19 at `&data[3]`. Roam BT should accept 0x11 and ignore the rest unless they appear.

### 3.4 Output reports

USB 0x05 is 32 bytes, interrupt OUT ([Linux-ps] `DS4_OUTPUT_REPORT_USB_SIZE`, [hid-tools]/[GP2040-PS4Desc] descriptor
Report ID 5, count 31). BT 0x11 is 78 bytes, interrupt channel DATA|Output, CRC seed 0xA2.

| USB 0x05 off | BT 0x11 off | Field | Source |
|---|---|---|---|
| 0 | 0 | Report ID 0x05 / 0x11 | all |
| - | 1 | **hw_control**: 0x80 = HID data present, 0x40 = CRC present, bits 0-5 = BT report interval in ms (0/1 = 1 ms, 0x3F = disabled). Linux default 4 ms. SDL uses `0xC0 \| interval`. BlueRetro 0xC4/0xC0. | [Linux-ps] `DS4_OUTPUT_HWCTL_*`, [SDL-ps4], [BlueRetro-ps] |
| - | 2 | audio_control. 0 in Linux, SDL and BlueRetro. (DS4Windows has a commented-out 0xA0.) | [Linux-ps] |
| 1 | 3 | valid_flag0: 0x01 rumble, 0x02 lightbar colour, 0x04 lightbar blink, 0x10 vol L, 0x20 vol R, 0x40 mic vol, 0x80 speaker vol | [Linux-ps] (bits 0-2), [DS4Windows-DS4] comments (bits 4-7) |
| 2 | 4 | valid_flag1. Linux 0. DS4Windows writes 0x04 (meaning **UNCONFIRMED**). | |
| 3 | 5 | reserved | |
| 4 | 6 | Right motor (weak/high-frequency) 0-255 | [Linux-ps], [SDL-ps4] |
| 5 | 7 | Left motor (strong/low-frequency) 0-255 | |
| 6-8 | 8-10 | Lightbar R, G, B | |
| 9 | 11 | Blink on time (10 ms units) | [Linux-ps] |
| 10 | 12 | Blink off time (10 ms units) | |
| 11-18 | 13-20 | reserved | [SDL-ps4] `DS4EffectsState_t` |
| 19 | 21 | Headphone volume L | [SDL-ps4] |
| 20 | 22 | Headphone volume R | |
| 21 | 23 | Mic volume | |
| 22 | 24 | Speaker volume | |
| 23-31 | 25-73 | reserved (zero) | |
| - | 74-77 | CRC32 le, seed 0xA2, over bytes 0-73 | |

Third-party pads may want rumble and lightbar updated together. Linux always sets 0x03 for that reason.
Pass the flags through unchanged.

### 3.5 Feature reports

| ID | Dir | Size incl. ID (USB / BT) | Meaning | Who reads it | Source |
|---|---|---|---|---|---|
| 0x02 | GET | **37** / 37 in BT descriptor (no CRC) | IMU calibration, **USB layout** (3.6) | Linux (USB), SDL (USB, and on BT as the mode-switch trigger), DS4Windows (USB) | [Linux-ps], [SDL-ps4], [DS4Windows-DS4] |
| 0x05 | GET | n/a on USB / **41** (37 data + CRC32 seed 0xA3) | IMU calibration, **BT layout** (3.6) | Linux (BT), SDL (BT), DS4Windows (BT) | same |
| 0x03 | GET | 48 | "Definition"/capabilities. Third-party pads only. | SDL for non-Sony VIDs | [SDL-ps4], [GP2040-PS4Driver] |
| 0x12 | GET | **16** (USB only) | Pairing info: [1..6] **controller BD_ADDR, little-endian**. [7..9] = 08 25 00 (BT class of device). [10..15] = paired host BD_ADDR, little-endian. | Linux (USB, MAC/duplicate check), SDL (USB serial), DS4Windows (USB MAC = HID "serial"), BlueZ cable pairing | [Linux-ps], [SDL-ps4] `ReadWiredSerial`, [DS4Windows-HidDevice] `ReadSerial(18)`, [BlueZ-sixaxis], [GP2040-PS4Driver] `output_0x12` |
| 0x13 | SET | 23 | Set pairing: host BD_ADDR (le) + 16-byte link key | BlueZ, PS4 console | [BlueZ-sixaxis], [dsremap] |
| 0x14 | SET | 17 | PS4 console pairing/connect control | PS4 console | [dsremap] |
| 0x81 | GET | 7 | Alternative MAC read (bytes 1-6, le) | hid-tools emulation | [hid-tools] |
| 0xA3 | GET | **49**, both buses, never CRC | Firmware info: build date/time strings at 1-16, hw_version le16 at 35, fw_version le16 at 41 | Linux (both buses) | [Linux-ps], [hid-tools] sample, [GP2040-PS4Driver] |
| 0xE2 | SET | | DS4 USB-dongle disconnect | DS4Windows (dongle only) | [DS4Windows-DS4] |
| 0xF0/0xF1/0xF2 (+0xF3) | SET/GET | 64/64/16 | **PS4 console authentication** | PS4 console only | [dsremap], [GP2040-PS4Driver] |

**Authenticity:** nothing on Windows checks it. No PC source (Linux, SDL, DS4Windows, BlueZ) touches
0xF0 to 0xF3. Only the PS4 console uses them ([dsremap]). GP2040-CE implements auth only for console
mode. A virtual device can STALL 0xF0 to 0xF3.

### 3.6 Calibration layouts and BT 0x05 to USB 0x02 conversion

All values are le16 signed. From [Linux-ps] `dualshock4_get_calibration_data` and [SDL-ps4]
`HIDAPI_DriverPS4_LoadOfficialCalibrationData`; both agree.

| Byte | USB 0x02 | BT 0x05 (and USB dongle) |
|---|---|---|
| 1-2 | gyro pitch bias | gyro pitch bias |
| 3-4 | gyro yaw bias | gyro yaw bias |
| 5-6 | gyro roll bias | gyro roll bias |
| 7-8 | gyro pitch plus | gyro pitch plus |
| 9-10 | **gyro pitch minus** | **gyro yaw plus** |
| 11-12 | **gyro yaw plus** | **gyro roll plus** |
| 13-14 | **gyro yaw minus** | **gyro pitch minus** |
| 15-16 | **gyro roll plus** | **gyro yaw minus** |
| 17-18 | gyro roll minus | gyro roll minus |
| 19-20 | gyro speed plus | gyro speed plus |
| 21-22 | gyro speed minus | gyro speed minus |
| 23-24 / 25-26 | accel X plus / minus | same |
| 27-28 / 29-30 | accel Y plus / minus | same |
| 31-32 / 33-34 | accel Z plus / minus | same |
| 35-36 | unknown (copy) | unknown |
| 37-40 | n/a (USB report is 37 bytes) | CRC32 (seed 0xA3) |

Conversion: set the report ID to 0x02, copy 1-8 and 17-36, and re-order the 6 gyro plus/minus words as above.
Drop the CRC. Return 37 bytes.

**Fallback if no GET_REPORT:** synthesize an "ideal" calibration. Values derived from the [hid-tools] sample
reports, which show speed ±540, gyro plus/minus around ±8800 and accel ±8100 to 8200: biases 0, gyro speed
plus/minus 540, gyro plus +8640 and minus −8640 per axis (gives 1/16 deg/s per LSB), accel plus +8192 and
minus −8192 (1 g = 8192). Linux and SDL both cope with any non-degenerate values. [Linux-ps] even
substitutes defaults when the denominator is 0. **UNCONFIRMED** how much per-unit error this leaves.

### 3.7 USB device to present

From [dsremap] (09CC, decoded raw dump):
- Device: bcdUSB 2.00, class 0, bMaxPacketSize0 64, VID 054C, PID 05C4/09CC, bcdDevice 0x0100, 1 configuration.
- Configuration (wTotalLength 225, 4 interfaces, bus-powered 500 mA):
  - IF0 Audio Control.
  - IF1 Audio Streaming OUT (EP 0x01 iso, 132 bytes, bInterval 1).
  - IF2 Audio Streaming IN (EP 0x82 iso, 34 bytes, bInterval 1).
  - **IF3 HID**: EP **0x84 IN** interrupt 64 bytes bInterval **5**, EP **0x03 OUT** interrupt 64 bytes bInterval **5**,
    report descriptor **507 bytes**.
- Report descriptor bytes:
  - v1: [hid-tools] class `PS4ControllerUSB`, lines 1022-1273 (507 bytes, annotated).
  - The GP2040-CE descriptor ([GP2040-PS4Desc] `ps4_report_descriptor`) is a cut-down DS4-compatible
    variant that adds feature 0x03. Do not use it for a Sony VID.
  - v2 (09CC) exact bytes: **UNCONFIRMED**, no data source fetched. The same length (507) is reported. Using the v1
    descriptor with PID 09CC is low-risk because SDL, Linux and DS4Windows don't parse it for Sony devices.
- **Audio interfaces: not needed** for normal use. GP2040-CE's PS4 mode presents only an HID interface
  and is used with PC software. SDL does not filter Sony devices by interface number ([SDL-hidapijoystick]).
  Presenting HID as interface 0 alone is fine for SDL. Whether Steam's own enumeration cares is **UNCONFIRMED**.
  To be safe, keep HID at **interface number 3** with three stub audio interfaces (an AC
  interface with zero-bandwidth AS alt 0s). Only do this if a stub is cheap in the USB/IP layer. Otherwise HID only.

USB report layouts: input 0x01 is in 3.2/3.3, output 0x05 in 3.4.

### 3.8 What a virtual DS4 must answer (GET_REPORT feature)

| ID | Answer | Requested by on Windows |
|---|---|---|
| 0x02 | 37 bytes built from BT 0x05 (3.6), or the synthetic fallback | SDL (when sensors are enabled), DS4Windows, Steam (**UNCONFIRMED**, assumed SDL-like) |
| 0x12 | 16 bytes: [1..6] controller address (BTstack's remote addr, little-endian), [7..9] 08 25 00, [10..15] Pico's own BD_ADDR (le) | SDL (serial), DS4Windows (MAC). **Needed for both.** No GET_REPORT from BT required. |
| 0xA3 | 49 bytes. Real one via BT GET (no CRC), or a plausible synthetic (copy [hid-tools] sample layout) | Linux only. Low priority on Windows. |
| 0x81 | 7 bytes MAC (optional) | not seen in Windows tools |
| others | STALL | |

Windows' `HidD_GetFeature` sends GET_REPORT with wLength = the descriptor's largest feature report (64 for DS4).
The device must return the report's real length, which can be shorter than wLength.

SET_REPORT feature from Windows: **drop 0x13/0x14** (re-pairing). 0xF0 is console auth (drop). Anything else:
forward with `hid_host_send_set_report(FEATURE)` only if known safe. Default: drop and ACK.

### 3.9 BT to USB input conversion (per report)

1. If BT ID == 0x01 (reduced, 10 bytes): build a USB 0x01 with bytes 1-4 sticks, 5-7 buttons, 8-9 triggers copied
   from BT bytes 1-9. Neutral IMU and no touches. `num_touch_reports=0`. status1 bit 2 = 0. Then (re)send the mode-switch output.
2. If BT ID == 0x11 (78 bytes) and `data[1] & 0x80`: optionally verify the CRC. Then:
   - `USB[1..32] = BT[3..34]` (common block).
   - Force `USB[31] &= ~0x04` (dongle-disconnected bit; should already be 0).
   - `USB[33] = min(BT[35], 3)`.
   - `USB[34..60] = BT[36..62]` (first 3 touch frames). If BT had 4 frames, the 4th (BT 63-71) is lost or could be
     sent as an extra USB report. The latest state is what matters, so prefer **frames 2-4** if `BT[35]==4`.
     Linux and SDL take the last frame as current. Choosing which frames to keep is a design choice (**UNCONFIRMED** best practice).
   - `USB[61..63] = 0`.
3. status0 cable bit (0x10): leave as received (0 on BT = on battery). Both Linux and SDL then report
   "discharging, level×10+5 %", which is the truth.

### 3.10 USB to BT output conversion

- Input: USB 0x05 (32 bytes; accept shorter writes and zero-fill).
- Output buffer, 78 bytes zeroed:
  - `BT[0]=0x11`.
  - `BT[1]=0xC0 | interval`. Use 4 (250 Hz), matching USB, or the owner's choice.
  - `BT[2]=0x00`.
  - `BT[3..33] = USB[1..31]`.
  - `BT[74..77] = CRC32(seed 0xA2, BT[0..73])` little-endian.
- Send with `hid_host_send_report` (interrupt channel). Coalesce bursts. Steam and SDL resend periodically, and the
  BT link is slower than USB.

---

## 4. DualSense and DualSense Edge

### 4.1 Bluetooth connection and initialisation

- Pairing: Create+PS until the lightbar flashes. Normal Classic HID with bonding.
- After connecting, the DualSense sends a **reduced 0x01 report** (10 bytes, DS4-like order: LX, LY, RX, RY,
  3 button bytes, L2, R2; [SDL-ps5] `PS5SimpleStatePacket_t`). SDL also accepts a 78-byte 0x01.
- **Switch to full 0x31 reports** in either of these ways:
  - Send any 0x31 output report. [SDL-ps5] `TickleBluetooth` comment: "We can't even send an invalid effects
    packet, or it will put the controller in enhanced mode". [BlueRetro-ps] sends 0x31 outputs at init.
  - Or read feature 0x09 or 0x20. [SDL-ps5] comments: "This will also enable enhanced reports over Bluetooth". [Linux-ps]
    reads 0x20 then 0x05.
- **Lightbar:** on BT the DualSense plays a connect animation and keeps its own colour. [Linux-ps]
  `dualsense_reset_leds` sends valid_flag2 bit 1 (LIGHTBAR_SETUP_CONTROL_ENABLE) with `lightbar_setup=0x02`
  (LIGHT_OUT, fade out) before programming the lightbar. [SDL-ps5] instead waits until the input sensor
  timestamp is ≥ 10,200,000 (×0.33 µs ≈ 3.4 s) before sending "LED reset" (valid_flag1 bit 3) and the colour.
  **Roam BT:** Windows-side software believes it is on USB, so it won't wait. The node or service should apply one of
  these procedures after connect and **re-send the last lightbar/player-LED state** once the animation has ended.
- Edge: same BT protocol and same report IDs ([Linux-ps], [SDL-ps5]).

### 4.2 Input report

USB 0x01 is 64 bytes. BT 0x31 is 78 bytes: `[0]=0x31`, `[1]` = sequence/flags byte (**UNCONFIRMED** meaning),
then the same 63-byte payload as USB at offset 2, then CRC at 74-77. **BT offset = USB offset + 1.**
Sources: [Linux-ps] `dualsense_input_report`, [SDL-ps5] `PS5StatePacket_t`.

| USB off | BT 0x31 off | Field |
|---|---|---|
| 0 | 0 | Report ID 0x01 / 0x31 |
| - | 1 | BT seq/flags (**UNCONFIRMED**) |
| 1-4 | 2-5 | LX, LY, RX, RY (0x80 centre; Y down = larger) |
| 5 | 6 | L2 analog |
| 6 | 7 | R2 analog |
| 7 | 8 | Report sequence counter |
| 8 | 9 | bits 0-3 hat (0-7, 8 = released). 0x10 Square, 0x20 Cross, 0x40 Circle, 0x80 Triangle |
| 9 | 10 | 0x01 L1, 0x02 R1, 0x04 L2, 0x08 R2, 0x10 Create, 0x20 Options, 0x40 L3, 0x80 R3 |
| 10 | 11 | 0x01 PS, 0x02 Touchpad click, 0x04 Mic-mute button. **Edge:** 0x10 Fn left, 0x20 Fn right, 0x40 left paddle, 0x80 right paddle ([Linux-ps] `DS_EDGE_BUTTONS_*`, [SDL-ps5]) |
| 11 | 12 | buttons[3], reserved |
| 12-15 | 13-16 | Reserved in Linux. SDL calls it "packet sequence" (le32). |
| 16-21 | 17-22 | Gyro X, Y, Z: le16 signed |
| 22-27 | 23-28 | Accel X, Y, Z: le16 signed |
| 28-31 | 29-32 | Sensor timestamp le32, **0.33 µs units** ([Linux-ps]) |
| 32 | 33 | Reserved (SDL: sensor temperature) |
| 33-36 | 34-37 | Touch point 0. Same 4-byte format as DS4 (bit 7 of byte 0 = 1 means not touching). Range 1920×1080 ([Linux-ps] `DS_TOUCHPAD_*`). |
| 37-40 | 38-41 | Touch point 1 |
| 41-52 | 42-53 | Reserved in Linux. SDL marks 41-48 unknown and 49-52 a second timer (le32). Community docs place adaptive-trigger status/feedback bytes here (**UNCONFIRMED**, exact offsets not verified). |
| 53 | 54 | status0: bits 0-3 battery (0-10 → ×10 %+5), bits 4-7 charging state (0 discharging, 1 charging, 2 full, 0xA/0xB temperature/voltage error, 0xF error) ([Linux-ps]) |
| 54 | 55 | status1: 0x01 headphone plugged, 0x02 mic plugged, 0x04 mic-mute LED/state ([Linux-ps]). 0x08 = USB connected ([SDL-ps5] `ucConnectState`). |
| 55 | 56 | status2 (unknown) |
| 56-63 | 57-64 | Reserved |
| - | 65-73 | BT-only extra (unknown) |
| - | 74-77 | CRC32 le, seed 0xA1 |

BT to USB: `USB[0]=0x01`, `USB[1..63] = BT[2..64]`. Optionally set `USB[54] |= 0x08` (USB-connected bit) to look
fully "wired". Nothing in the sources requires it. **UNCONFIRMED** whether any game reads it. Leaving it 0 tells the
truth about charging.

Reduced BT 0x01 (before switching): sticks at 1-4, buttons at 5-7 (DS4 layout: hat+face, shoulders, PS/TP),
triggers at 8-9. If one arrives, build a USB 0x01 by re-ordering into the full layout above. Normally it lasts only
until the first output is sent.

### 4.3 Output report

USB **0x02**:
- [Linux-ps] and [dualsensectl] declare 63 bytes.
- The USB descriptor declares count 47, so **48 bytes** with ID ([dogtopus-gist], [hid-tools]). SDL sends 48 bytes.
- Windows `WriteFile`/`HidD_SetOutputReport` uses the descriptor length (48).
- **Accept 48 to 64 bytes.**

BT **0x31** is 78 bytes:
- `[0]=0x31`.
- `[1] = (seq << 4) | 0`. seq counts 0-15, incrementing on every report ([Linux-ps]; SDL sends 0x00).
- `[2] = 0x10` (tag: "must be set", [Linux-ps]).
- Common block at `[3..49]`, zeros up to 73.
- CRC32 seed 0xA2 at 74-77.

> **Source disagreement:** [DS4Windows-DualSense] and [BlueRetro-ps] send BT 0x31 with `[1]=0x02` and the common
> block starting at `[2]` (one header byte fewer). Both apparently work on real hardware, so byte 1 is probably a
> format selector. **Use the Linux/SDL/dualsensectl layout** (`[1]=seq<<4`, `[2]=0x10`, common at `[3]`). Linux's is written by
> Sony. **UNCONFIRMED** what byte 1 = 0x02 means.

Common block (47 bytes). Offset C is relative to the block: USB offset = C+1, BT offset = C+3.
Sources: [Linux-ps] `dualsense_output_report_common`, [dualsensectl], [SDL-ps5] `DS5EffectsState_t`.

| C | USB | BT | Field |
|---|---|---|---|
| 0 | 1 | 3 | valid_flag0: 0x01 compatible vibration (rumble v1), 0x02 haptics select (stop audio haptics), **0x04 right-trigger effect, 0x08 left-trigger effect**, 0x10 headphone volume, 0x20 speaker volume, 0x40 mic volume, 0x80 audio control |
| 1 | 2 | 4 | valid_flag1: 0x01 mic-mute LED, 0x02 power-save control, 0x04 lightbar colour, 0x08 release LEDs / LED reset, 0x10 player LEDs, 0x20 haptic low-pass filter, 0x40 vibration attenuation, 0x80 audio control 2 |
| 2 | 3 | 5 | Right motor (weak) 0-255 (rumble emulation) |
| 3 | 4 | 6 | Left motor (strong) 0-255 |
| 4 | 5 | 7 | Headphone volume 0-0x7F |
| 5 | 6 | 8 | Speaker volume 0-0xFF (accepted range about 0x3D-0x64 per [Linux-ps]) |
| 6 | 7 | 9 | Mic volume 0-0x40 |
| 7 | 8 | 10 | audio_control: bits 0-1 force internal/headset mic, bit 2 echo cancel, bit 3 noise cancel, bits 4-5 output path, bits 6-7 input path ([dualsensectl]) |
| 8 | 9 | 11 | Mic-mute LED: 0 off, 1 solid, 2 pulse ([SDL-ps5]) |
| 9 | 10 | 12 | power_save_control: 0x01 touch off, 0x02 motion off, 0x04 haptics off, 0x08 audio off, 0x10 mic mute, 0x20 speaker mute, 0x40 headphone mute, 0x80 haptics mute ([dualsensectl]) |
| 10 | 11 | 13 | **Right trigger effect mode** |
| 11-20 | 12-21 | 14-23 | Right trigger effect parameters (10 bytes) |
| 21 | 22 | 24 | **Left trigger effect mode** |
| 22-31 | 23-32 | 25-34 | Left trigger effect parameters (10 bytes) |
| 32-35 | 33-36 | 35-38 | host timestamp (le32) ([dualsensectl]) |
| 36 | 37 | 39 | reduce motor power ([dualsensectl]) |
| 37 | 38 | 40 | audio_control2: bits 0-2 speaker pre-gain, bit 4 beam forming |
| 38 | 39 | 41 | valid_flag2: 0x01 LED brightness, 0x02 lightbar setup, **0x04 compatible vibration v2** (improved rumble, firmware ≥ 2.21/2.24) |
| 39 | 40 | 42 | haptics flags (bit 0 low-pass) ([dualsensectl]) |
| 40 | 41 | 43 | reserved |
| 41 | 42 | 44 | lightbar_setup: 0x01 light on, 0x02 fade out |
| 42 | 43 | 45 | LED brightness |
| 43 | 44 | 46 | Player LEDs: bitmask 0x01-0x10 (5 LEDs; centre = 0x04). Bit 0x20 = instant, no fade ([DS4Windows-DualSense] comment). |
| 44-46 | 45-47 | 47-49 | Lightbar R, G, B |

Trigger effect modes ([dualsensectl] constants): 0x05 off, 0x21 feedback, 0x22 bow/weapon-like, 0x23 galloping,
0x25 weapon, 0x26 vibration, 0x27 machine. Older "raw" modes 0x01 (continuous) and 0x02 (section) are used by
[DS4Windows-DualSense] and [BlueRetro-ps]. Parameter encodings: see [dualsensectl] `command_trigger_*` and
Nielk1's trigger-effect documentation (not fetched). **Roam BT passes these bytes through unchanged, so it does
not need to understand them.**

**Rumble flag choice** ([SDL-ps5], [Linux-ps]):
- SDL reads firmware info 0x20. If `fw[44..45]` (le16 "update version") ≥ **0x0224**, or the device is an Edge, SDL
  uses **valid_flag2 0x04**. Otherwise it uses valid_flag0 0x01 with halved strength. Both also set valid_flag0 0x02.
- Linux uses the v2 flag if the update version is ≥ 2.21 (0x0215). Note the different threshold.
- If the virtual device answers 0x20 with a synthetic "new" firmware but the real controller has old firmware, SDL
  sends only the v2 flag and rumble may not work (**UNCONFIRMED**: this behaviour is inferred). Mitigations:
  1. GET_REPORT 0x20 from the real controller and pass it through (preferred).
  2. In the service, when valid_flag2 bit 2 is set and the real firmware is old, also set valid_flag0 bit 0.

USB to BT output conversion:
- Take `USB[1..min(len-1, 71)]` and copy it to `BT[3..]`, zero-filling to 73.
- `BT[0]=0x31`, `BT[1]=seq<<4`, `BT[2]=0x10`. Increment seq mod 16.
- CRC seed 0xA2 over `BT[0..73]`.
- Send on the interrupt channel.

### 4.4 Feature reports

USB descriptor ([dogtopus-gist], 273-byte version) declares: 0x05 (41 bytes), 0x08 (48), 0x09 (20), 0x0A (27),
0x20 (64), 0x21 (5), 0x22 (64), 0x80-0x84 (64 / 10 for 0x82), 0x85 (3), 0xA0 (2), 0xE0 (64), 0xF0/0xF1 (64),
0xF2 (16), 0xF4 (64), 0xF5 (4). BT descriptor ([hid-tools] PS5ControllerBluetooth): 0x05, 0x08, 0x09, 0x20,
0x22, 0x80-0x83, 0xF0-0xF2, with the same sizes. **The same IDs are used on both buses.** On BT, GET replies carry CRC32
(seed 0xA3) in their last 4 bytes and SETs carry CRC32 seed 0x53.

| ID | Size | Meaning | Readers | Virtual-device answer |
|---|---|---|---|---|
| 0x05 | 41 | IMU calibration. **Same field layout as DS4 USB 0x02** (bias ×3, then pitch+/−, yaw+/−, roll+/−, speed+/−, accel X/Y/Z +/−) at bytes 1-34 ([Linux-ps] `dualsense_get_calibration_data`). BT: CRC at 37-40. | Linux, SDL (size ≥ 35), DS4Windows | Real BT 0x05 with CRC bytes zeroed (**UNCONFIRMED** what a real USB unit returns in 37-40; [hid-tools] sample has zeros), or synthetic (same values as DS4 fallback) |
| 0x08 | 48 | BT control. `[1]=2` turns BT off / powers off ([dualsensectl] `command_power_off`) | dualsensectl | Drop on USB (meaningless on wired) |
| 0x09 | 20 | Pairing info: [1..6] controller BD_ADDR little-endian. Rest: probably host address etc. (**UNCONFIRMED**; [hid-tools] zeros). | SDL (serial), DS4Windows (MAC), Linux | Build locally: [1..6] remote addr (le). Optionally [10..15] Pico addr (**UNCONFIRMED** offset) |
| 0x0A | 27 | Set pairing (USB only) | PS5, tools | **Drop** |
| 0x20 | 64 | Firmware info: [1..11] build date, [12..19] build time, [20..21] fw_type, [22..23] sw_series, [24..27] hardware_info (le32), [28..31] firmware_version (le32), [32..43] device info, **[44..45] update_version (le16)**, [48..59] three more versions, [60..63] CRC (BT) | Linux (mandatory: probe fails without it), SDL (rumble mode), DS4Windows | Pass the real one through (CRC bytes zeroed), or synthetic with update_version ≥ 0x0224 |
| 0x22 / 0x80-0x85 / 0xE0 / 0xF4 / 0xF5 | | Test, factory and firmware-update commands ([dualsensectl] uses 0xF4/0xF5 for firmware update) | dualsensectl update | STALL / drop. **Never forward firmware updates over this link.** |
| 0xF0-0xF2 | | PS5 console authentication | PS5 only | STALL. Irrelevant on PC. |

### 4.5 USB device to present

From [dogtopus-gist] (real lsusb of 054C:0CE6):
- Device: bcdUSB 2.00, class 0, EP0 64, bcdDevice 0x0100, iManufacturer 1, iProduct 2, **iSerial 0**, 1 configuration.
- Configuration: wTotalLength 0x00E3, **4 interfaces**, attributes 0xC0, 500 mA.
  - IF0 Audio Control: USB Streaming input terminal 4 ch (L, R, LS, RS) feeding a Speaker. Headset input
    terminal 2 ch feeding USB Streaming.
  - IF1 Audio Streaming alt 1: EP 0x01 OUT iso adaptive, 392 bytes, **4 ch, 16-bit, 48 kHz**, bInterval 4.
    Channels 3/4 drive the haptic actuators ([DJm00n-gist], community. Sony itself says haptics on PC need USB).
  - IF2 Audio Streaming alt 1: EP 0x82 IN iso async, 196 bytes, 2 ch 16-bit 48 kHz (mic), bInterval 4.
  - **IF3 HID**: bcdHID 1.11, report descriptor **273 bytes**, EP **0x84 IN** interrupt 64 bytes **bInterval 6**,
    EP **0x03 OUT** interrupt 64 bytes bInterval 6.
- Edge: USB polling is 1000 Hz per [SDL-ps5] (sensor rate). Its descriptor bytes are **UNCONFIRMED**.
  Assume DualSense-like with extra (profile) feature reports. Use bInterval 1 for Edge.

**USB report descriptor, DualSense, 273 bytes**: data from the `ds5.desc.xxd` file in [dogtopus-gist]
(revision 5b48011d). [hid-tools] has an older 257-byte variant without 0xF4/0xF5.

```
05 01 09 05 a1 01 85 01 09 30 09 31 09 32 09 35
09 33 09 34 15 00 26 ff 00 75 08 95 06 81 02 06
00 ff 09 20 95 01 81 02 05 01 09 39 15 00 25 07
35 00 46 3b 01 65 14 75 04 95 01 81 42 65 00 05
09 19 01 29 0f 15 00 25 01 75 01 95 0f 81 02 06
00 ff 09 21 95 0d 81 02 06 00 ff 09 22 15 00 26
ff 00 75 08 95 34 81 02 85 02 09 23 95 2f 91 02
85 05 09 33 95 28 b1 02 85 08 09 34 95 2f b1 02
85 09 09 24 95 13 b1 02 85 0a 09 25 95 1a b1 02
85 20 09 26 95 3f b1 02 85 21 09 27 95 04 b1 02
85 22 09 40 95 3f b1 02 85 80 09 28 95 3f b1 02
85 81 09 29 95 3f b1 02 85 82 09 2a 95 09 b1 02
85 83 09 2b 95 3f b1 02 85 84 09 2c 95 3f b1 02
85 85 09 2d 95 02 b1 02 85 a0 09 2e 95 01 b1 02
85 e0 09 2f 95 3f b1 02 85 f0 09 30 95 3f b1 02
85 f1 09 31 95 3f b1 02 85 f2 09 32 95 0f b1 02
85 f4 09 35 95 3f b1 02 85 f5 09 36 95 03 b1 02
c0
```

**Audio interfaces: optional and not feasible now.**
- Without them: no controller speaker, no headset jack, no audio-driven haptics. Rumble emulation and adaptive triggers
  still work over HID.
- [SDL-hidapijoystick] doesn't check the interface number for Sony devices. Whether Steam or Sony's PC SDK
  (used by native-DualSense PC ports) needs the audio endpoint or interface 3 to enable triggers is **UNCONFIRMED**.
  Same recommendation as DS4: keep HID at interface 3 with stub audio interfaces if cheap.
- Over BT, audio/haptics travel in output reports 0x32-0x39 (BT descriptor sizes 142 to 547 bytes). Linux does not
  support them. DSX (closed source) recently added BT haptics. A Roam BT implementation would need reverse-engineered
  formats and much more BT bandwidth. **Future work at best.**

### 4.6 What a virtual DualSense must answer (GET_REPORT feature)

| ID | Required by | Notes |
|---|---|---|
| 0x09 | SDL (serial; read ≥ 7 bytes), DS4Windows (MAC) | Build locally |
| 0x20 | SDL (rumble mode; read ≥ 46 bytes), Linux (probe aborts if missing), DS4Windows | Pass through or synthesize |
| 0x05 | SDL (when sensors enabled; ≥ 35 bytes), DS4Windows, Linux (probe aborts if missing) | Pass through or synthesize |
| others | | STALL |

SDL reads 0x09 and 0x20 at init only if the first input report it sees is 64 bytes (USB). The virtual device must
already be streaming 64-byte 0x01 reports when SDL opens it ([SDL-ps5] `InitDevice`, which reads with a 16 ms timeout).
If no report arrives in time, SDL falls back to "simple" mode. **Send input reports continuously (every 4 ms),
not only on change.** The same applies to DS4 on BT in SDL, but our device is USB.

---

## 5. DualShock 3 / Sixaxis

### 5.1 Pairing and Bluetooth quirks

- **Pairing is by USB cable only.** The host writes feature **0xF5** (8 bytes): `[0]=0xF5, [1]=0x01,
  [2..7] = host BD_ADDR in big-endian order` (BlueZ byte-swaps from its little-endian bdaddr). Reading 0xF5 returns
  the currently stored host address at [2..7]. ([BlueZ-sixaxis] `sixaxis_set_central_bdaddr` /
  `sixaxis_get_central_bdaddr`.)
- The controller's own address comes from USB feature **0xF2** (17 bytes): device BD_ADDR at [4..9], big-endian
  ([Linux-sony] `sony_check_add`, [BlueZ-sixaxis]).
- After pairing, pressing PS makes the DS3 **page the stored host and open L2CAP PSM 0x11 (control) and 0x13
  (interrupt) itself**. There is no link key, no SSP and no encryption. The host must:
  - Accept incoming ACL and L2CAP from a device it has never bonded with. BlueZ looks the device up by
    the VID/PID it stored during cable pairing, then lowers its listening security level for cable-paired devices
    ([BlueZ-server] `dev_is_sixaxis`, "Use lower security to allow the cable paired devices to connect").
  - BlueZ starts SDP **after** the DS3 has opened the control channel (`sixaxis_browse_sdp`). So the DS3 does answer
    SDP once connected. It is not paired in the normal sense, though.
- **BTstack implications:**
  - `hid_host_init` registers PSM 0x11 and 0x13 with `gap_get_security_level()` ([BTstack-hid_host.c] L1197-1198).
    The default level 2 requires authentication. The DS3 can't authenticate, so either set
    `gap_set_security_level(LEVEL_0)` before `hid_host_init`, which lowers it for all devices, or add per-device handling.
    **UNCONFIRMED** whether BTstack allows per-address security.
  - The node must have page scan enabled and accept the connection (`hid_host_accept_connection`).
  - On incoming connections BTstack's hid_host runs an SDP query for the descriptor after the interrupt channel opens.
    If the DS3's SDP fails or times out, use the known descriptor (5.4) as a fallback (**UNCONFIRMED** whether it fails
    in practice).
- **Start reports:** SET_REPORT **feature 0xF4** with data `42 03 00 00` (report ID 0xF4 + 4 bytes) on the control
  channel ([Linux-sony] `sixaxis_set_operational_bt`, [SDL-ps3], [BlueRetro-ps3]). BTstack:
  `hid_host_send_set_report(cid, HID_REPORT_TYPE_FEATURE, 0xF4, {42 03 00 00}, 4)`.
- **Outputs over BT must go as SET_REPORT (output) on the control channel**, not as interrupt DATA. Linux sets
  `HID_QUIRK_NO_OUTPUT_REPORTS_ON_INTR_EP`. BlueRetro uses `BT_HIDP_SET_OUT` on the control channel. ShanWan clones
  are the exception (interrupt channel).
- BlueRetro waits 1 s after 0xF4 before sending the first output ("PS3 ctrl not yet ready to RX config"). SDL waits
  for the first input report before setting LEDs.
- No CRC anywhere.

### 5.2 Input report 0x01 (49 bytes; identical on USB and BT)

From [SDL-ps3] `HandleStatePacket` and [Linux-sony] `sixaxis_raw_event`.

| Off | Field |
|---|---|
| 0 | Report ID 0x01 |
| 1 | Reserved. **0xFF = invalid packet on BT, discard** (both sources) |
| 2 | 0x01 Select, 0x02 L3, 0x04 R3, 0x08 Start, 0x10 Up, 0x20 Right, 0x40 Down, 0x80 Left |
| 3 | 0x01 L2, 0x02 R2 (**UNCONFIRMED**, SDL doesn't map them), 0x04 L1, 0x08 R1, 0x10 Triangle, 0x20 Circle, 0x40 Cross, 0x80 Square |
| 4 | 0x01 PS |
| 5 | Reserved |
| 6-9 | LX, LY, RX, RY |
| 10-13 | Reserved |
| 14-17 | Pressure: Up, Right, Down, Left |
| 18-19 | Pressure: L2, R2 (= analog triggers) |
| 20-21 | Pressure: L1, R1 |
| 22-25 | Pressure: Triangle, Circle, Cross, Square |
| 26-29 | Reserved |
| 30 | Battery: 0-5 levels (0, 1, 25, 50, 75, 100 %). 0xEE charging, 0xEF full ([Linux-sony]) |
| 31-40 | Reserved (connection/status; **UNCONFIRMED**) |
| 41-42 | Accel X, **big-endian**, 10-bit, centre about 511, about 113 counts/g ([SDL-ps3] `ScaleAccel`) |
| 43-44 | Accel Y (BE) |
| 45-46 | Accel Z (BE) |
| 47-48 | Gyro Z (yaw only, BE) |

### 5.3 Output report 0x01 (rumble + LEDs)

36 bytes in Linux ([Linux-sony] `sixaxis_output_report`). SDL pads to 49. Default template from both:
`01 | 01 ff 00 ff 00 | 00 00 00 00 | LEDmask | ff 27 10 00 32 ×4 | 00 00 00 00 00`.

| Off | Field |
|---|---|
| 0 | Report ID 0x01 |
| 1 | padding |
| 2 | right (small) motor duration (0xFF = forever) |
| 3 | right motor on/off (0/1 only) |
| 4 | left (large) motor duration |
| 5 | left motor force 0-255 |
| 6-9 | padding |
| 10 | LED bitmap: LED1=0x02, LED2=0x04, LED3=0x08, LED4=0x10. 0x20 = "all off" (clone quirk) |
| 11-15 | LED4 timing: time_enabled, duty_length, enabled, duty_off, duty_on |
| 16-20 / 21-25 / 26-30 | LED3 / LED2 / LED1 timing (reverse order) |
| 31-35 | LED5 (not fitted) |

USB quirks ([Linux-sony]): the DS3 ignores output on the interrupt OUT endpoint. It wants **SET_REPORT on EP0**, and the
data phase must **not** include the report-ID byte (`HID_QUIRK_SKIP_OUTPUT_REPORT_ID`). On USB the DS3 also needs
GET_REPORT 0xF2 (and 0xF5) before it sends input. It doesn't keep state until PS is pressed.

### 5.4 USB device (if presented as a wired DS3)

- VID/PID 054C:0268.
- HID report descriptor 148 bytes: [hid-tools] `PS3Controller`, lines 141-217. Report IDs 0x01 (input 48 + output),
  0x02, 0xEE, 0xEF (features); 0xF2/0xF5/0xF4 are **not declared** but are used anyway.
- Endpoint layout: psdevwiki reports bInterval 1 for the DS3 per [dsremap]'s search snippet (**UNCONFIRMED**).
- Features to answer locally:
  - 0xF2 (17 bytes; [4..9] = controller address, big-endian; other bytes from [hid-tools] sample).
  - 0xF5 (8 bytes; [2..7] = Pico's address, BE).
  - **Never forward SET 0xF5** (DsHidMini writes it to pair to the PC's own radio).

### 5.5 BT to USB conversion

None. The 49-byte report is identical. Drop reports with `[1]==0xFF`. USB output arrives via EP0 SET_REPORT without the ID byte. Prepend 0x01 and send with
`hid_host_send_set_report(OUTPUT, 0x01, …)`.

---

## 6. How Windows, Steam and games use them

### 6.1 DualShock 3

- Windows: the wired DS3 enumerates as an HID game controller, but **no input arrives** until 0xF2 is read
  (Windows' HID stack never does that). Needs third-party DsHidMini, Sony's sixaxis.sys, or the old ScpToolkit
  ([SDL-ps3] comments, [DsHidMini-docs]).
- SDL: `HIDAPI_DriverPS3_IsEnabled` is **false by default on Windows**. There is a separate path for sixaxis.sys that
  polls GET_REPORT feature 0x00 ([SDL-ps3] `SonySixaxis`).
- Steam: community sources say Steam Input detects DS3 natively but lacks analog-button and motion support. Most
  guides still install DsHidMini ([pcgamer-ds3], [steam-ds3-thread]). Native Steam support without any driver on
  Windows is **UNCONFIRMED**.
- **Conclusion:** a virtual wired DS3 gives poor results on stock Windows. Presenting the DS3 as a **DS4** gives
  SDL/Steam support with no driver. The mapping is straightforward: buttons; accel → DS4 accel with scale/endianness
  conversion; DS3 has only 1 gyro axis; pressure lost. Rumble maps to DS4 motors; DS4 lightbar is dropped and LEDs set
  from the player index. The other option is the existing Xbox 360 profile. **Owner decision.**

### 6.2 DualShock 4 / DualSense / Edge

- **Windows:** no Sony driver. Generic HID game controller, so DirectInput games see buttons/axes from the report descriptor.
  No XInput, so XInput-only games need Steam Input or DS4Windows. DualSense audio interfaces get the
  in-box USB Audio driver (not relevant if not presented).
- **SDL (HIDAPI drivers ps4/ps5, on by default):**
  - Reads 0x12 (DS4) or 0x09 + 0x20 (DS5) at init over USB.
  - Reads calibration (0x02 / 0x05) when sensors are enabled.
  - Sends output reports (rumble/LED/player LEDs) only in "enhanced mode". On USB, enhanced reports are assumed. On
    BT the `SDL_HINT_JOYSTICK_ENHANCED_REPORTS` hint ("auto" by default) delays switching until the app uses
    rumble/LED/sensors, so DirectInput users of the same pad aren't broken.
  - **Because Roam BT presents USB, SDL sends outputs freely.**
  - USB is preferred over BT if both exist for the same serial (`HIDAPI_HasConnectedUSBDevice`). Make sure the
    controller isn't also paired directly with the PC's own Bluetooth.
- **Steam Input:** native support for DS4, DualSense and Edge over USB and BT (well known; Steam's
  implementation is closed). SDL's HIDAPI drivers originate from Valve, so the feature reads and outputs are presumably
  the same (**UNCONFIRMED** in detail). Steam sends output reports (lightbar, rumble, trigger effects) continuously
  while it has the device open. Throttle on the BT side if needed.
- **DS4Windows (schmaldeo fork; Ryochan7's original repo is gone):**
  - Reads 0x12/0x09 for MAC over USB. Over BT it uses the HID serial string.
  - Reads calibration 0x02 (USB) / 0x05 (BT) and DualSense 0x20/0x05.
  - Writes 0x05 (DS4 USB) / 0x02 (DS5 USB) outputs.
  - Grabs the device exclusively (HidHide) and emulates an Xbox 360 or DS4 via ViGEm.
  - Works with a virtual USB DS4/DS5 as long as the feature reads succeed.
- **Games with native DualSense support on PC** (Sony first-party ports etc.): adaptive triggers usually work over USB
  HID. Haptics need the USB audio interface (Sony: "USB connection required for haptic feedback" [sony-pc]).

### 6.3 USB vs Bluetooth behaviour differences that matter for Roam BT

| Topic | On a real USB pad | Roam BT consequence |
|---|---|---|
| SDL enhanced mode | Always on | SDL sends outputs immediately. Fine. |
| DualSense lightbar animation | None | Node/service must re-assert the lightbar after the BT animation (4.1) |
| Report rate | DS4 250 Hz (bInterval 5 → host polls 5 ms; the device reports every 4 ms per [Linux-ps] comment); DS5 bInterval 6; Edge 1000 Hz | BT delivers about 250 Hz (DS4 adjustable via hw_control). Repeat the last report if BT is late. Never stall the IN endpoint. |
| Battery / cable bit | Cable bit set (charging) | Forward BT status as-is (truthful "on battery") |
| Serial/MAC | Feature 0x12/0x09 | Answer locally from the BT address |
| Audio | Present | Not presented (DS5); DS4 audio also not presented |

---

## 7. Risks and unknowns

1. **No GET_REPORT in the tunnel.** Real calibration and DualSense firmware/rumble mode depend on it. Section 0, blocker 1.
2. **DualSense rumble on old firmware** if firmware info is synthesized (4.3).
3. **DualSense BT output header discrepancy** (Linux/SDL 3-byte header vs DS4Windows/BlueRetro 2-byte header). Use
   Linux/SDL. Validate on first hardware access.
4. **DS4 v2 / Edge exact USB descriptors** not found as data. Using the DS4 v1 / DualSense descriptor with the right PID
   is probably fine for SDL/Steam/DS4Windows (they key on VID/PID and report IDs, not descriptor bytes), but
   **UNCONFIRMED** for the Edge (games may probe Edge-only feature reports for profiles).
5. **Interface number / composite layout.** Unknown whether Steam or native PC ports require HID on interface 3 or the
   presence of audio interfaces. Mitigation: stub audio interfaces if cheap.
6. **Touch frame loss** for DS4 (4 BT frames → 3 USB frames). Minor.
7. **DS3:** pairing needs USB-host access (Windows helper or PIO-USB host). Needs BTstack security level 0. SDP fallback
   descriptor. Windows driver situation makes a wired-DS3 profile nearly useless. Clone controllers behave differently.
8. **Bandwidth:** Steam and SDL resend outputs often. DS4/DS5 BT outputs are 78 bytes each. Coalesce and rate-limit
   (e.g. ≤ 1 per 10 ms unless rumble/trigger values changed).
9. **Pairing-altering feature writes** (DS4 0x13/0x14, DS5 0x0A, DS3 0xF5) and firmware-update reports (DS5 0xF4/0xF5)
   must never be forwarded.
10. **Third-party "DS4" BT pads** may never leave reduced 0x01 mode or may reject outputs. Linux's minimal-report path
    is the model. Treat as best-effort.
11. **Duplicate device:** if the user also pairs the controller with Windows' own Bluetooth, SDL prefers the USB
    (virtual) one, but Steam/DS4Windows may show two. Document for users.

---

## 8. Implementation checklist (derived from the above)

Node (BTstack):
- [ ] On DS4 connect: send BT 0x11 output (`[1]=0xC4`, flags 0x03 with player colour, CRC) via `hid_host_send_report`.
- [ ] On DualSense/Edge connect: send BT 0x31 output (lightbar_setup fade-out per Linux, then colour/player LEDs; seq/tag/CRC). Re-send the lightbar after about 3.4 s (sensor timestamp ≥ 10.2 M).
- [ ] On DS3 connect (incoming, security level 0): SET_REPORT feature 0xF4 `42 03 00 00`. After about 1 s send output 0x01 via SET_REPORT on the control channel.
- [ ] Add tunnel GET_REPORT(feature, id) → reply bytes (BTstack `hid_host_send_get_report`). Fetch DS4 0x05, DS5 0x20 + 0x05 once per connection and cache them.

Service (virtual USB):
- [ ] DS4: descriptors per 3.7. IN conversion per 3.9. OUT per 3.10. Features per 3.8.
- [ ] DualSense/Edge: descriptors per 4.5. IN per 4.2. OUT per 4.3. Features per 4.6. Stream input continuously.
- [ ] DS3: owner decision (6.1). If DS3-as-DS4: write a converter (5.2 → 3.2).

---

## 9. Sources

Permalinks pinned to the commits read on 2026-12-15.

| Tag | File / page | Used for |
|---|---|---|
| [Linux-ps] | [drivers/hid/hid-playstation.c @0c96cc2](https://github.com/torvalds/linux/blob/0c96cc29d5403fd53da416cbb3689282fecf5b24/drivers/hid/hid-playstation.c). Constants L77-178 and L335-401. Structs L236-333 and L454-556. `ps_get_report` L799. DS calibration/firmware/MAC L1023-1205. DS output L1254-1435. DS parse L1438-1640. DS4 calibration/firmware/MAC L1938-2185. DS4 output L2276-2385. DS4 parse L2388-2560. Device table L2930-2960. | DS4/DualSense/Edge layouts, CRC seeds, feature IDs/sizes, init, rumble v2, LED reset |
| [Linux-sony] | [drivers/hid/hid-sony.c @0c96cc2](https://github.com/torvalds/linux/blob/0c96cc29d5403fd53da416cbb3689282fecf5b24/drivers/hid/hid-sony.c). Output struct L469-495. Raw event L940-1010. `sixaxis_set_operational_usb/bt` L1388-1452. Output L1714-1772. `sony_check_add` L2010-2060. Probe quirks L2155-2270. | DS3 init, quirks, output layout, battery, accel |
| [SDL-ps3] | [src/joystick/hidapi/SDL_hidapi_ps3.c @d73f31d](https://github.com/libsdl-org/SDL/blob/d73f31d611ca903b81703c4d56d2d93096cd326b/src/joystick/hidapi/SDL_hidapi_ps3.c). IsEnabled L102-132. Init L157-220. Effects L222-317. State L438-506. | DS3 layout, Windows default-off |
| [SDL-ps4] | [src/joystick/hidapi/SDL_hidapi_ps4.c @d73f31d](https://github.com/libsdl-org/SDL/blob/d73f31d611ca903b81703c4d56d2d93096cd326b/src/joystick/hidapi/SDL_hidapi_ps4.c). Report/feature enums L50-75. Structs L77-117. `ReadFeatureReport` L209. Init L290-475. Calibration L476-560. Tickle/enhanced L694-800. Effects L955-1030. CRC/validity L1250-1330. | Feature reads, mode switch, output layouts, `data[31]` check |
| [SDL-ps5] | [src/joystick/hidapi/SDL_hidapi_ps5.c @d73f31d](https://github.com/libsdl-org/SDL/blob/d73f31d611ca903b81703c4d56d2d93096cd326b/src/joystick/hidapi/SDL_hidapi_ps5.c). Enums/structs L56-170. Init L406-460. Calibration L587. Effects L702-830. Send L1086-1115. Read loop L1590-1640. | DualSense init, firmware threshold 0x0224, LED reset timing, effects layout |
| [SDL-usb_ids] | [src/joystick/usb_ids.h @d73f31d](https://github.com/libsdl-org/SDL/blob/d73f31d611ca903b81703c4d56d2d93096cd326b/src/joystick/usb_ids.h) L63-65, L179-186 | VID/PIDs |
| [SDL-hidapijoystick] | [src/joystick/hidapi/SDL_hidapijoystick.c @d73f31d](https://github.com/libsdl-org/SDL/blob/d73f31d611ca903b81703c4d56d2d93096cd326b/src/joystick/hidapi/SDL_hidapijoystick.c) | No interface-number filtering for Sony |
| [hid-tools] | [hidtools/device/sony_gamepad.py @0579ecd](https://github.com/bentiss/hid-tools/blob/0579ecdb4e041ce93c18ca45b3e8a2584f9ce952/hidtools/device/sony_gamepad.py) (GitHub mirror of gitlab.freedesktop.org/libevdev/hid-tools; used by the kernel's `tools/testing/selftests/hid/tests/test_sony.py`). DS3 rdesc L141-217. DS4 BT rdesc L718-895. DS4 USB rdesc L1022-1273. DS5 BT rdesc L1686-1821. DS5 USB rdesc L1933-2060. Sample feature replies L231-262, L1283-1340, L1596-1640. | Report descriptors as data, emulated feature replies |
| [dogtopus-gist] | [gist dogtopus/894da226… "DualSense descriptor"](https://gist.github.com/dogtopus/894da226d73afb3bdd195df41b3a26aa) rev 5b48011d (`interface.txt` lsusb, `ds5.desc.xxd`) | DualSense USB configuration and 273-byte descriptor |
| [dsremap] | [dsremap reverse-engineering notes](https://dsremap.readthedocs.io/en/latest/reverse.html) | DS4 (09CC) USB config, 507-byte descriptor length, PS4 boot sequence, 0x02 switches BT mode |
| [dualsensectl] | [nowrep/dualsensectl main.c @d3ae2fa](https://github.com/nowrep/dualsensectl/blob/d3ae2fa272e1bf9a5c08a0ded3f374b40f7c73ac/main.c). Defines L27-128. Output struct L160-215. Firmware struct L230-269. Power-off L435-460. Triggers L800-1000. | Full valid-flag bits, trigger fields, feature SET CRC seed 0x53, firmware-info layout |
| [BlueRetro-ps] | [main/bluetooth/hidp/ps.c @e1a9831](https://github.com/darthcloud/BlueRetro/blob/e1a9831a875f5313a923160a1379a7ebbfaa2b11/main/bluetooth/hidp/ps.c) and [ps.h](https://github.com/darthcloud/BlueRetro/blob/e1a9831a875f5313a923160a1379a7ebbfaa2b11/main/bluetooth/hidp/ps.h) (Apache-2.0) | BT host init of DS4/DS5 via output report (no GET_REPORT), alternative DS5 BT header |
| [BlueRetro-ps3] | [main/bluetooth/hidp/ps3.c @e1a9831](https://github.com/darthcloud/BlueRetro/blob/e1a9831a875f5313a923160a1379a7ebbfaa2b11/main/bluetooth/hidp/ps3.c) | DS3 BT init (0xF4 on control channel, outputs as SET_REPORT, 1 s delay) |
| [GP2040-PS4Desc] | [headers/drivers/ps4/PS4Descriptors.h @3f55ab8](https://github.com/OpenStickCommunity/GP2040-CE/blob/3f55ab8a8ad45bd131f9f30b2fb78306b1e63953/headers/drivers/ps4/PS4Descriptors.h) | DS4-compatible HID-only device, touch range |
| [GP2040-PS4Driver] | [src/drivers/ps4/PS4Driver.cpp @3f55ab8](https://github.com/OpenStickCommunity/GP2040-CE/blob/3f55ab8a8ad45bd131f9f30b2fb78306b1e63953/src/drivers/ps4/PS4Driver.cpp) L54-68, L844-930 | 0x12 layout (CoD 08 25 00), 0xA3 sample, 0x03 definition, auth only for console |
| [DS4Windows-DS4] | [schmaldeo/DS4Windows DS4Device.cs @ecae27a](https://github.com/schmaldeo/DS4Windows/blob/ecae27a553aad85417e9912105f7d789ee104971/DS4Windows/DS4Library/DS4Device.cs) L798-842 (calibration), L1559-1620 (outputs) | Windows-side feature reads, output flag meanings, v1 BT yaw fix |
| [DS4Windows-DualSense] | [DualSenseDevice.cs @ecae27a](https://github.com/schmaldeo/DS4Windows/blob/ecae27a553aad85417e9912105f7d789ee104971/DS4Windows/DS4Library/InputDevices/DualSenseDevice.cs) L158-178, L1000-1300 | DS5 BT header variant, trigger/LED byte comments |
| [DS4Windows-HidDevice] | [HidDevice.cs @ecae27a](https://github.com/schmaldeo/DS4Windows/blob/ecae27a553aad85417e9912105f7d789ee104971/DS4Windows/HidLibrary/HidDevice.cs) L236-270 | MAC via feature 0x12 (USB) or the HID serial string (BT) |
| [BlueZ-sixaxis] | [plugins/sixaxis.c @7ee714c](https://github.com/bluez/bluez/blob/7ee714ce58a25b5c350294d80d34b7428ac50706/plugins/sixaxis.c) L95-245 | DS3 0xF2/0xF5 and DS4 0x12/0x13 address formats |
| [BlueZ-server] | [profiles/input/server.c @7ee714c](https://github.com/bluez/bluez/blob/7ee714ce58a25b5c350294d80d34b7428ac50706/profiles/input/server.c) L63-178, L271-290 | DS3 incoming connection, SDP after connect, lowered security |
| [BTstack-hid_host.h] / [BTstack-hid_host.c] | [src/classic/hid_host.h @8084741](https://github.com/bluekitchen/btstack/blob/80847419689c627717684551d3dde0e8c47299cf/src/classic/hid_host.h) L246-269. [hid_host.c](https://github.com/bluekitchen/btstack/blob/80847419689c627717684551d3dde0e8c47299cf/src/classic/hid_host.c) L965-995, L1197-1198 | GET/SET_REPORT and send_report APIs, security level, SDP on incoming |
| [DsHidMini-docs] | [nefarius/DsHidMini](https://github.com/nefarius/DsHidMini), [docs.nefarius.at DsHidMini](https://docs.nefarius.at/projects/DsHidMini/How-to-Install/) | DS3 on Windows needs a driver |
| [pcgamer-ds3] / [steam-ds3-thread] | [PC Gamer PS3 controller guide](https://www.pcgamer.com/ps3-controller-on-pc-guide/), [Steam forum thread](https://steamcommunity.com/discussions/forum/1/4031347831099658308) | Steam DS3 support limits (community, low confidence) |
| [sony-pc] | [PlayStation accessories for PC](https://www.playstation.com/en-gr/pc) | Haptics need USB on PC |
| [DJm00n-gist] | [gist DJm00n/f5e3062d…](https://gist.github.com/DJm00n/f5e3062d54cc675827e5578f904efe0d) | Haptics on audio channels 3/4 (community) |

Not consulted (blocked to automated fetch): psdevwiki DS4-USB / DS4-BT / DualShock 3 pages, controllers.fandom.com
(Nielk1) DualShock 4 / DualSense data-structure pages, ds4drv. Their known content (audio report formats, DS5 trigger
feedback bytes, DS4 status bits 5-7) is marked UNCONFIRMED above. Worth reading manually before implementing audio or
trigger-feedback features.
