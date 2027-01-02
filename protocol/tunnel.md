# Blueteeth tunnel protocol, version 1

How a node and the service talk over the node's USB tunnel interface
(plan §4.3). This file is the reference: the C code (`firmware/src/tunnel_*`)
and the Rust code (`service/core/src/tunnel/`) both follow it, and both are tested
against `vectors.txt` in this folder. Change all three together.

The key and signature labels (`roamba v2 n2s`, `roamba discovery`, `roamba join v2 …`,
`roamba-fw-sig-v1`) and the magics (`RMBA`, `RMBB`, `RMBJ`) come from the project's name before
the rename to Blueteeth. They are protocol, not branding, and stay byte-for-byte: nodes in the field
and saved keys depend on them (`docs/rename.md`).

## 1. Transport

- The tunnel is interface 3 of the node's USB device (`1209:0002` during
  development), with one bulk endpoint each way: OUT `0x03` (service to node)
  and IN `0x83` (node to service), 64-byte packets.
- On Windows, Microsoft OS 2.0 descriptors bind WinUSB to it, so no driver is
  installed. Its device interface GUID is `{b3a4598a-2a53-4631-981c-a6b169b94ffd}`.
- Each direction is a **byte stream**. Frame boundaries don't follow USB
  packet boundaries: one packet may hold several frames, and one frame may
  span several packets.
- All multi-byte numbers are **little-endian**.

## 2. Frames

```text
offset  size  field
0       2     magic       0x52 0x4D ("RM")
2       1     type        message type (§4)
3       1     flags       0 in version 1; receivers ignore it
4       2     seq         sequence number (§2.1)
6       2     length      payload length, 0 to 2048
8       4     timestamp   sender's clock in microseconds (§2.2)
12      n     payload     `length` bytes, laid out per message type (§4)
12+n    2     crc         CRC-16 of bytes 0 to 12+n-1 (§2.3)
```

A frame is 14 bytes plus its payload, so 14 to 2062 bytes.

### 2.1 Sequence numbers

Each sender counts its own frames from 0, adding 1 per frame and wrapping
after 65535. The two directions count separately. A receiver that sees a gap
knows frames were lost (for example, the node dropped them because the service
wasn't reading). It logs the gap and carries on; nothing is resent.

What a node drops first (firmware 0.14.8, `link_room.h`): input reports, which the next
report replaces. Its send queue takes them only while 1024 bytes stay free for everything
else (`DEV_CONNECTED`, `DEV_DISCONNECTED`, bond records and answers, whose loss would leave
the service's picture wrong), and while no more than 7168 bytes wait: a software node's
larger queue holds no more old input than a USB node's. A frame leaves over USB, not
Wi-Fi, from the service's first frame over USB.

### 2.2 Timestamps

The sender's own microsecond clock (the node's `time_us_32()`), when the frame
was made; it wraps every 71.6 minutes. The two ends' clocks are unrelated:
compare them only through `PING`/`PONG` (§4.3), which lets the service
estimate the offset. For `INPUT_REPORT` the timestamp is when the report
arrived over Bluetooth, which is what latency is measured from.

### 2.3 Checksum

CRC-16/CCITT-FALSE: polynomial `0x1021`, initial value `0xFFFF`, no
reflection, no final XOR. The check value for the ASCII bytes `123456789` is
`0x29B1`.

USB already checks every packet, so the CRC isn't there to catch line noise.
It lets a receiver find frame boundaries again after starting mid-stream (§3).

### 2.4 Limits

The payload is at most **2048 bytes** (`TUNNEL_MAX_PAYLOAD`). Report
descriptors are usually under 600 bytes, so this leaves plenty of room in
`DEV_CONNECTED`. A sender never makes a bigger frame. A receiver treats a header
with a larger length as not a frame (§3).

## 3. Reading a stream

Read bytes into a buffer and repeat:

1. Find the magic. Throw away any bytes before it.
2. Wait for the 12-byte header. If `length` is over 2048, it isn't a frame:
   throw away the first magic byte and go back to 1.
3. Wait for the payload and CRC. If the CRC doesn't match, throw away the
   first magic byte and go back to 1.
4. It's a frame. Hand it on, remove it from the buffer, and go back to 1.

Throwing away just one byte means a frame hidden in what looked like a broken
one is still found. A receiver counts the bytes it throws away; any nonzero
count outside start-up suggests a bug.

When the service opens a node's tunnel it doesn't know what is left in the
node's transmit buffer, so it starts reading mid-stream and relies on these
rules. It then fences off the old frames:

1. The service sends `PING` with a cookie it hasn't used before, then `SYNC`.
2. It reads and drops every frame until the `PONG` carrying that cookie.
3. Everything after that `PONG` is new: `HELLO`, then the connected devices
   (§4.1), then live traffic.

The node sends nothing after USB is configured until it receives its first
frame, so a node with no service listening doesn't fill its buffers.

## 4. Messages

Types are grouped by purpose. A receiver **ignores a type it doesn't know**,
since the length tells it how far to skip, and may answer with `ERROR`. A
message's payload may be longer than its layout below: receivers ignore the
extra bytes, so later versions can add fields at the end. A payload shorter
than its layout is an error.

| Type | Name | Direction | Version |
|---|---|---|---|
| `0x01` | `HELLO` | node → service | 1 |
| `0x02` | `SYNC` | service → node | 1 |
| `0x10` | `DEV_CONNECTED` | node → service | 1 |
| `0x11` | `DEV_DISCONNECTED` | node → service | 1 |
| `0x12` | `INPUT_REPORT` | node → service | 1 |
| `0x13` | `OUTPUT_REPORT` | service → node | 1 |
| `0x14` | `HANDOFF_OVERRIDES` | service → node | 1 (firmware 0.11.18, §14) |
| `0x15` | `INPUT_OFFER` | service → node | 1 (firmware 0.14.0, §22) |
| `0x16` | `INPUT_BATCH` | node → service | 1 (firmware 0.14.0, §22) |
| `0x20` | `PING` | either | 1 |
| `0x21` | `PONG` | either | 1 |
| `0x22` | `LOG` | node → service | 1 |
| `0x23` | `ERROR` | either | 1 |
| `0x25` | `NODE_BOARD` | node → service | 1 (firmware 0.11.16) |
| `0x26` | `RADIO_STATS` | node → service | 1 (firmware 0.15.0, §11) |
| `0x27` | `RADIO_WATCH` | service → node | 1 (firmware 0.15.0, §11) |
| `0x28` | `SETUP_NETWORK_GET` | service → node | 1 (firmware after 0.15.0, §8) |
| `0x29` | `SETUP_NETWORK` | node → service | 1 (firmware after 0.15.0, §8) |
| `0x2A` | `WIFI_CHANGE` | service → node | 1 (firmware 0.21.0, §8) |
| `0x2B` | `WIFI_CHANGE_STATE` | node → service | 1 (firmware 0.21.0, §8) |
| `0x2C` | `CAPTURE_START` | service → node | 1 (firmware 0.21.3, §11.1) |
| `0x2D` | `CAPTURE_STEP` | node → service | 1 (firmware 0.21.3, §11.1) |
| `0x60` | `GET_REPORT` | service → node | 1 (firmware 0.5) |
| `0x61` | `REPORT_REPLY` | node → service | 1 (firmware 0.5) |
| `0x30`–`0x3F` | identity, bonds, pairing | | reserved (M6) |
| `0x40`–`0x45` | choosing a room | | §14 (firmware 0.11) |
| `0x46`–`0x4A` | the shared identity | | §15 (firmware 0.10.1) |
| `0x4B`–`0x4C` | reconnect a device (§16) | | |
| `0x4D`–`0x4E` | unknown devices (§17) | | firmware 0.11.10 |
| `0x4F` | coordination | | reserved |
| `0x50`–`0x5F` | fallback mode | | reserved (M5) |
| `0x62`–`0x6F` | feature reports | | reserved |
| `0x70`–`0x7F` | maintenance (reboot to bootloader) | | reserved |
| `0x90`–`0x94` | key slots | | §20 (firmware 0.12.0) |
| `0xA0`–`0xA3` | sharing between servers | | §21 (servers only; nodes never see them) |
| `0xB0` | `CONSOLE_INPUT` | service → node | 1 (firmware 0.17.0, §23) |
| `0xB1` | `CONSOLE_INPUT_ACK` | node → service | 1 (firmware 0.17.0, §23) |
| `0xB2` | `CONSOLE_OUTPUT` | node → service | 1 (firmware 0.18.0, §23.4) |
| `0xB3` | `CONSOLE_STATUS` | node → service | 1 (firmware 0.17.0, §23) |
| `0xB4` | `SWITCH2_WAKE` | service → node | 1 (firmware 0.22.0, §24) |
| `0xB5` | `SWITCH2_WAKE_DONE` | node → service | 1 (firmware 0.22.0, §24) |
| `0xB6` | `SWITCH2_HEARD` | node → service | 1 (firmware 0.22.0, §24) |
| `0xB8` | `PAD_SET` | service → node | 1 (firmware 0.26.0, §27) |
| `0xB9` | `PAD_IDENTITY` | service → node | 1 (firmware 0.26.0, §27) |
| `0xBA` | `PAD_STATUS` | node → service | 1 (firmware 0.26.0, §27) |
| `0xBB` | `PAD_REPORT` | either | 1 (firmware 0.26.0, §27) |
| `0xBC` | `PAD_ASK` | node → service | 1 (firmware 0.26.0, §27) |
| `0xC0` | `AUDIO_FORMAT` | node → service | 1 (firmware 0.24.0, §25) |
| `0xC1` | `AUDIO_PLAY` | service → node | 1 (firmware 0.24.0, §25) |
| `0xC2` | `AUDIO_DATA` | service → node | 1 (firmware 0.24.0, §25) |
| `0xC3` | `AUDIO_VOLUME` | either | 1 (firmware 0.24.0, §25) |
| `0xC4` | `AUDIO_STATUS` | node → service | 1 (firmware 0.24.0, §25) |
| `0xC5` | `AUDIO_CALL` | service → node | 1 (firmware 0.27.0, §25) |
| `0xC6` | `AUDIO_MIC` | either | 1 (firmware 0.28.0, §25) |
| `0xC7` | `AUDIO_VOICE` | either | 1 (firmware 0.28.0, §25) |
| `0xCB` | `AUDIO_WATCH` | service → node | 1 (firmware 0.29.0, §25) |
| `0xCC` | `AUDIO_HEARD` | node → service | 1 (firmware 0.29.0, §25) |
| `0xC8` | `TV_SET` | service → node | 1 (firmware 0.25.0, §26) |
| `0xC9` | `TV_INPUT` | service → node | 1 (firmware 0.25.0, §26) |
| `0xCA` | `TV_STATUS` | node → service | 1 (firmware 0.25.0, §26) |

In the layouts, `dev` is the node's index for a connected Bluetooth device,
0 to 254. It's valid from that device's `DEV_CONNECTED` until its
`DEV_DISCONNECTED`, and may be reused afterwards.

### 4.1 Start-up

**`HELLO`** (node → service): who the node is. Sent in answer to `SYNC`.

```text
0  2  protocol_version   1
2  1  firmware_major
3  1  firmware_minor
4  1  firmware_patch
5  1  max_devices        how many devices the node can hold at once
6  2  max_payload        largest payload it accepts (2048 in version 1)
```

The node's serial number is its USB serial number, so `HELLO` doesn't repeat it.

**`NODE_BOARD`** (node → service, firmware 0.11.16): which board the node is and what it can
do. Sent after every `HELLO`.

```text
0  1  features      bit 0: takes firmware updates over the tunnel (§9)
                    bit 1: its USB port can be controllers for a console (§23,
                    firmware 0.17.0)
                    bit 2: plays sound on Bluetooth headphones (§25, firmware 0.24.0)
                    bit 3: can be a TV box's remote (§26, firmware 0.25.0)
                    bit 4: can be a Bluetooth controller (§27, firmware 0.26.0)
                    bit 5: opens the microphone of headphones (§25, firmware 0.28.0)
1  1  name_len      at most 64
2  …  name          the Pico SDK's board name (PICO_BOARD), ASCII:
                    pimoroni_pico_plus2_w_rp2350, pico2_w or pico_w; on an ESP32
                    "esp32_" and the board (esp32_atom_u)
…  1  serial_len    firmware 0.11.26: at most 32
…  …  serial        the node's serial number, ASCII letters and digits (as in its USB
                    descriptor on a Pico; "E532" and the factory MAC on an ESP32)
```

The serial number is how the service knows a node on a USB-serial chip (an ESP32 board),
whose USB descriptor is the chip's: it opens the port, fences (§3), reads `NODE_BOARD`, and
then runs the node under that number, fencing again. Without it (firmware before 0.11.26) it
uses the chip's own serial number, or the port's name.

The Pico W (RP2040) clears bit 0: it has no A/B partitions or trial boot, so it is updated by
its USB drive only (`docs/boards.md`). A node that sends no `NODE_BOARD` (before 0.11.16) is a
Pimoroni Pico Plus 2 W that takes updates.

**`SYNC`** (service → node): no payload. "Tell me everything." The node
answers with `HELLO`, then one `DEV_CONNECTED` for each device connected now.
The service sends it after opening the tunnel, so it never depends on frames
sent before it was listening.

### 4.2 Devices

**`DEV_CONNECTED`** (node → service): a Bluetooth HID device is connected and
its report descriptor is known.

```text
0     1  dev
1     1  transport          1 = Classic, 2 = LE
2     1  address_type       0 = public, 1 = random (LE only; 0 for Classic)
3     6  address            as written, most significant byte first
                            (28:CD:C1:00:00:A1 is 28 CD C1 00 00 A1)
9     1  id_source          0 = unknown, 1 = Bluetooth SIG, 2 = USB-IF
10    2  vendor_id          from the Device ID record or PnP ID; 0 if unknown
12    2  product_id         as above
14    2  version            as above
16    1  name_length        n, 0 to 64
17    n  name               UTF-8, not NUL-terminated
17+n  2  descriptor_length  m, at least 1
19+n  m  descriptor         the HID report descriptor, as the device gave it
…     1  generation         firmware 0.14.0: how many devices have had this dev,
                            wrapping (§22); left out if the message has no room
```

If the whole message would be over 2048 bytes, the node doesn't announce the
device. It sends a `LOG` error naming it instead.

**Switch 2 controllers** (Joy-Con 2, Pro Controller 2, NSO GameCube; firmware
0.6) aren't HID devices: they have Nintendo's own GATT service. The node
announces them as LE devices with id_source 2, vendor 0x057E, the product ID
from their advert, and a made-up vendor report descriptor. Their reports
carry that service's characteristics: input 0x05 is the common state
notification, input 0x06 a command response; output 0x01 is written to the
vibration characteristic and output 0x02 to the command characteristic, as
given. `GET_REPORT` answers "no such report". See `firmware/src/switch2.h`.
A node connects one that `PAIR` named, or whose advert carries the shared Bluetooth address.
Anyone in range can read that address and advertise it, so the service takes a Switch 2
controller only if it was paired from the window before: it doesn't choose a node for any other
(`ADV_SEEN` kind 2), and answers its `DEV_CONNECTED` with `DEV_DROP`. These controllers have no
keys, so one that copies a paired controller's own address can't be told apart from it.

**`DEV_DISCONNECTED`** (node → service): the device is gone.

```text
0  1  dev
1  1  reason   the Bluetooth (HCI) disconnect reason, such as 0x08 (timeout)
                or 0x13 (device ended the link); 0 if not known
```

**`INPUT_REPORT`** (node → service): one input report from a device.

```text
0  1  dev
1  n  report   the report as a USB HID host would see it: starting with its
               report ID if the descriptor uses IDs. At least 1 byte.
```

The frame's timestamp is when the report arrived over Bluetooth.

**`OUTPUT_REPORT`** (service → node): send a report to a device (keyboard
LEDs, rumble).

```text
0  1  dev
1  1  report_type  2 = output, 3 = feature
2  n  report       starting with its report ID if the descriptor uses IDs.
                   At least 1 byte.
```

A node that has no such `dev` drops it and answers `ERROR`.

**`GET_REPORT`** (service → node): read a report from a device: the
Bluetooth HID GET_REPORT (Classic) or a read of the report's characteristic
(LE). Controllers keep calibration, firmware versions and serial numbers in
feature reports that drivers read when the device appears.

```text
0  1  dev
1  1  report_type  1 = input, 2 = output, 3 = feature
2  1  report_id    0 if the device doesn't use report IDs
3  2  request      any value; echoed in the REPORT_REPLY
```

The node answers every `GET_REPORT` for a device it has with one
`REPORT_REPLY`, at most about 1 s later. A device handles one at a time: a
second while one is running is answered `busy` at once. A node with no such
`dev` answers `ERROR` 3, and firmware before 0.5 answers `ERROR` 1 (unknown
type).

**`REPORT_REPLY`** (node → service): the answer.

```text
0  1  dev
1  2  request      from the GET_REPORT
3  1  status       0 = ok, 1 = refused by the device, 2 = busy,
                   3 = no such report, 4 = timed out, 5 = couldn't send
4  1  report_type  from the GET_REPORT
5  n  report       only if status is 0: the report, starting with its
                   report ID if the device uses IDs. May be empty.
```

While a Classic device is answering, BTstack holds back that device's
`SET_REPORT`s (feature and output reports on the control channel); interrupt
channel output reports are unaffected.

### 4.3 Diagnostics

**`PING`** (either way): asks the other end to answer.

```text
0  4  cookie   any value; echoed in the PONG
```

**`PONG`** (either way): the answer, sent at once.

```text
0  4  cookie      from the PING
4  4  ping_time   the PING frame's timestamp, copied
```

The frame's own timestamp is the answerer's clock as it answers. A service
that sends a `PING` at its time `t0`, and gets the `PONG` back at `t1` with
node time `n`, knows the node's clock read `n` at about `(t0 + t1) / 2`.

**`LOG`** (node → service): a line for the service's log.

```text
0  1  level   1 = error, 2 = warning, 3 = info, 4 = debug
1  n  text    UTF-8, no line break, at most 200 bytes
```

Never secrets: no keys, as with the node's serial console.

From firmware 0.11.15 the first `SYNC` after each boot also brings one `LOG` saying why the node
started (docs/ota.md, "Reset report"): warning (2) when the reset wasn't expected (a watchdog
timeout, brown-out, RUN pin, ...), info (3) for power on or a restart the node chose. It starts
"boot N (version, partition P, <type> boot[, on trial]): <cause>".

**`ERROR`** (either way): a received frame couldn't be acted on.

```text
0  1  code         1 = unknown type, 2 = payload too short,
                   3 = no such device, 4 = device can't take that report
1  1  frame_type   type of the frame that caused it
2  2  frame_seq    seq of the frame that caused it
```

## 5. Versions

`HELLO.protocol_version` is the node's version. The service supports version
1. A later version may add message types and add fields at the end of
payloads (§4); anything else that a version 1 reader would misread needs a new
`protocol_version`, and the service then refuses nodes it can't speak to,
with a log line saying which firmware to install.

## 6. Test vectors

`vectors.txt` holds frames and streams that both implementations must agree
on, one per line:

```text
frame  <name> <type> <seq> <timestamp> <payload hex or -> <frame hex>
stream <name> <input hex> <frame names, comma-separated, or ->
```

All numbers are decimal except the hex fields. For a `frame` line, encoding the
fields must give exactly the frame bytes, and decoding the bytes must give the
fields. For a `stream` line, reading the input as one stream (§3) must produce
exactly the named frames, in order. Lines starting with `#` are comments.

## 8. The tunnel over Wi-Fi (firmware 0.8)

The same frames can run over an encrypted TCP connection instead of USB (gui-plan §7.1).

**Setup, over USB only.** The service sends `NET_SETUP` (0x70): a 32-byte key made for this
node, the service's IPv4 address (4 bytes, in order a.b.c.d) and its port (u16 LE): 38 bytes.
The node stores it in flash and answers `NET_SETUP_DONE` (0x71) with one status byte (0 =
stored, 1 = refused). A `NET_SETUP` arriving over the network is dropped. The service makes a
fresh key for every `NET_SETUP` (it never sends a key it already holds, so a USB device giving
another node's serial learns nothing), and never sets up a USB device whose serial is a computer
id (`RC…`, §19).

**Connecting.** The node connects to the stored address whenever it has Wi-Fi and the service
hasn't sent it a frame over USB for 3 s (USB always wins). It sends a 37-byte hello:

| Bytes | Field |
|---|---|
| 4 | `RMBA` |
| 1 | link version: 2 (firmware 0.11.14 and later, and main computers, §19), 1 before |
| 16 | the node's serial (its USB serial number, ASCII hex) |
| 16 | node nonce, random |

**Link version 2 (firmware 0.11.14): forward secrecy.** Right after the hello (in the same
write) the node sends its ephemeral X25519 public key Pn (32 bytes, RFC 7748), made from 32 fresh
random bytes for this connection. The service looks up that node's key and answers with its own
16-byte random nonce and its own ephemeral public key Ps (48 bytes). Each side computes the
X25519 shared secret Z from its ephemeral secret and the other's public key, and refuses (closes
the connection) if Z is all zeros (the other key is a low-order point). Both then make two keys,
each HMAC-SHA256(node key, label ‖ node nonce ‖ service nonce ‖ Z ‖ Pn ‖ Ps), with labels
`roamba v2 n2s` (node to service) and `roamba v2 s2n` (service to node), and wipe the ephemeral
secrets and Z. The node key still authenticates the link: the keys only match on both sides with
it, and the first record (the service's `PING`) opens only if they do, so a record that fails to
open is the key check. A node key that leaks later opens no recorded session: that needs Z, which
needs an ephemeral secret, gone once the keys are made.

**Link version 1** (firmware before 0.11.14) has no X25519 step: the service answers only its
16-byte nonce and the keys are HMAC-SHA256(node key, label ‖ node nonce ‖ service nonce), labels
`roamba n2s` and `roamba s2n`. A leaked node key opens every recorded version 1 session.

**Which version (no downgrade).** The node sends version 2 and never falls back to 1: a service
that answers otherwise is one it can't use (the keys don't match and the first record fails), so
a man in the middle that rewrites the version byte only breaks the link. The service takes
version 1 only from a node that has never shown version 2 with its current key: once a version 2
connection's first record from the node opens (the node has proved it holds the key), the
service notes it next to the key (`node-<serial>.v2` in the secrets folder, owner-only) and
refuses version 1 from that node from then on, logging why (at most once a minute per address). A
new key for the node (`NET_SETUP`) drops the note. A computer's id (`RC…`, §19) always needs
version 2. A node put back by hand to firmware before 0.11.14 is refused over Wi-Fi until it is
set up again over USB.

The service closes a connection that doesn't send its first 37 bytes (69 for version 2, with the
public key; or a join's first step, §19.1) within 1 s of connecting, takes at most 2 connections in this handshake at once from one
address and 32 in all (more are closed at once), and logs refused connections at most once a
minute per address, with a count. A hello is only a claim: the connection is taken as that node
(and the node shown as connected) only once it has answered the first `PING` over the sealed
link, which needs the node's key, so a hello with a real node's serial can't keep the node out.

**Records.** After that, each direction is a stream of records: a u16 LE length, then that many
bytes of ChaCha20-Poly1305 ciphertext with its 16-byte tag at the end. The plaintext is tunnel
bytes (whole frames, read as in §3). The nonce is the record count in that direction (u64 LE,
from 0) followed by four zero bytes; no associated data. A record that fails to open, a length
over the largest frame plus 16, or no nonce within 5 s closes the connection. From firmware
0.11.12 the node also closes a connected link that brings no record for 5 s (the service sends
`PING` every 200 ms), so a half-open connection (the PC asleep, or moved by DHCP) is noticed and
the node reconnects, and listens to beacons (§18). Both sides reconnect from scratch, with fresh
nonces, every time.

**Wi-Fi setup (firmware 0.8.2).** Over USB only, like `NET_SETUP`:

- `WIFI_SETUP` (0x72), service → node: ssid_len u8, ssid, pass_len u8, password. An ssid_len of
  0 forgets the stored network. A non-empty password is 8-63 bytes. The node answers
  `WIFI_SETUP_DONE` (0x73) with a status byte (0 = stored and joining, 1 = refused). The
  password is never echoed, logged or sent back.
- `WIFI_STATUS` (0x74), node → service, sent after every SYNC and whenever the Wi-Fi or
  network-link state changes: configured u8 (0/1), link_status i8 (0 down, 1 joining, 2 joined
  without an address, 3 up, -1 failed, -2 network not found, -3 wrong password), rssi i8 (dBm,
  0 if unknown), IPv4 [4], net u8 (0 idle, 1 connecting, 2 handshake, 3 connected), ssid_len
  u8, ssid, then from firmware 0.14.1 channel u8 (the access point's, 0 if unknown; Pico
  nodes fill it in from 0.14.7, when they chose the access point).

**Changing the network, with a test (firmware 0.21.0).** Over USB or the encrypted link. A node on Wi-Fi is
out of reach while it tries a new network, so it tests the network and goes back by itself.

- `WIFI_CHANGE` (0x2A), service → node: id u32 LE (the service's, not 0), flags u8 (bit 0: test), ssid_len
  u8, ssid, pass_len u8, password, with the limits of `WIFI_SETUP`. Without the test the node stores the
  network and joins it. With it, the stored network stays until the new one is proven: a Blueteeth service
  starts a session (SYNC) over it, or, for a node on USB or one that knows no service, it has an address
  for 3 s. Not proven within 90 s, or restarted meanwhile: the node goes back to the stored network. It
  starts 0.5 s after the message, so the answer leaves first. While one is tried, another is ignored.
- `WIFI_CHANGE_STATE` (0x2B), node → service: id [4] (the change's), state u8 (0 refused, 1 trying, 2 kept,
  3 went back, 4 stored without a test), why i8. Sent as the answer, when the test ends, and after every
  SYNC if there was ever a change (the result survives a restart). `why`, for 0 and 3: -1 couldn't join, -2
  network not found, -3 wrong password, 1 still joining, 2 no address, 3 joined but no service reached, 4
  restarted, 5 couldn't store it, 6 not a valid name or password, 7 busy (updating, or its set-up network
  is open).

**The phone set-up network (firmware after 0.15.0).** The Wi-Fi network a node opens to be set up from a
phone has a password of the node's own (docs/gui-plan.md, "First-time Wi-Fi setup without a computer").

- `SETUP_NETWORK_GET` (0x28), service → node, no payload. Sent when a node with firmware after 0.15.0
  connects, over USB or the encrypted link. Older nodes answer `ERROR` (unknown type), so they
  aren't asked.
- `SETUP_NETWORK` (0x29), node → service: ssid_len u8, ssid, pass_len u8, password. pass_len 0: the node
  couldn't store one, and doesn't open the network. The service keeps it with its keys, so the window can
  show it while the node is offline, and shows it only to an administrator who asks. Never logged, and
  not in the window's state, diagnostics or what servers share.

### 8.1 Test vectors

Known answers for the key derivation and the records, computed by the service
(`service/core/src/tunnel/net.rs`, RustCrypto) and checked against OpenSSL. All hex.

Link version 1:

```text
node key        000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
node nonce      a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0
service nonce   b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0
n2s key         867785b9a452a5dd7a65020b6b22806485cdc57108cb8ed6c908c0125fbe576d
s2n key         b7c143e598cf69f895a5f1a10dcab9d5cf0e8080e11bf8fa21d6951157c25111
plaintext       524d2000000004000000000078563412435d
record 0 (n2s)  22002682d549afe860438bbaf6ff3620fc3b93e0934865a60bb52e28f95484c5a2c7656f
record 1 (n2s)  2200e9a4c145fec7552ecddcef54266ff6c5a8c1b58f630955adbb57863ec1d330b35851
```

The plaintext is a `PING` frame (seq 0, timestamp 0, cookie `0x12345678`). Records 0 and 1 are
that same plaintext sealed with the n2s key as the node's first and second records (counter 0
and 1), length prefix included: the same plaintext gives different ciphertext because the
counter is the nonce.

Link version 2, with the same node key, nonces and plaintext. The ephemeral secrets are RFC 7748
§6.1's (Alice's for the node, Bob's for the service), so the public keys and Z are the RFC's.
Computed by the service (`x25519-dalek`, RustCrypto), checked by the firmware host tests
(mbedtls, `firmware/tests/test_net_kx.c`) and by `protocol/check_link_v2.py` (X25519 and
ChaCha20-Poly1305 written from the RFCs in plain Python).

```text
v2 node secret      77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a
v2 node public      8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a
v2 service secret   5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb
v2 service public   de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f
v2 shared           4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742
v2 n2s key          f419924142c487012df1008c8a230f65900426877a87a30acba8964d2f6772fb
v2 s2n key          196f2b6414c7f12efdebcaf21800a2052cf8c51e6f7e4e9b50ec78b5de755444
v2 record 0 (n2s)   2200dc4b0c39c2cac37493e6514e082d0aa81536c43f9bd5a8b9ef7f159aedadd886be09
v2 record 0 (s2n)   2200c12b90c82db925642763b9621c7344b621212eaa38d5dfa6f05962e2bdf97d773221
```

The two records are the `PING` plaintext sealed as the first record (counter 0) with the n2s and
the s2n key.

Notes on the service side (clarifications, not format changes): it seals each frame as its own
record, never more than one largest frame (2062 bytes) of plaintext per record, which is what
the node's buffer holds. It closes a connection that sends nothing for 5 s once open (the node
answers its `PING`s every 200 ms), and refuses a connection from a node that is already
connected, by USB or Wi-Fi.

**Wi-Fi scan (firmware 0.8.3).** Over USB, and from firmware 0.21.1 over Wi-Fi too:

- `WIFI_SCAN` (0x75), service → node, no payload. Starts a scan (about 2-4 s). The CYW43439 is
  2.4 GHz only, so 5 GHz networks never appear. Joining pauses while it runs; a node that has joined
  stays joined, but what it sends and receives may stutter.
- `WIFI_SCAN_RESULT` (0x76), node → service, when the scan ends: status u8 (0 = done, 1 =
  couldn't scan), count u8, then per network (strongest first, one entry per name, hidden
  networks left out, at most 24): rssi i8 (dBm), secured u8 (0 = open), channel u8, ssid_len u8,
  ssid.

## 9. Firmware updates (firmware 0.9)

Messages 0x77–0x7C update a node's firmware over either link. The layout, flow and statuses
are in `docs/ota.md` §3. All integers are little-endian. A node built without update support
answers them with `ERROR` (unknown type).

### 9.1 Signed updates (firmware 0.11.13)

From 0.11.13 `UPDATE_BEGIN` is 103 bytes: the 39 bytes before (size u32, sha256 [32], version
u8×3), then the signature [64]. The signature is ECDSA P-256 (SHA-256), `r‖s` big-endian, by
the sending PC's firmware signing key over the 55-byte message

```
"roamba-fw-sig-v1" (16, ASCII) | version major, minor, patch (3) | size u32 LE (4) | sha256 (32)
```

A node on 0.11.13 or later checks it with the public key built into its firmware and answers
`UPDATE_READY` status 5 to a 39-byte (unsigned) request or a bad signature, and status 6 to a
version older than it runs or has run (anti-rollback). After `UPDATE_END` it checks the
signature again over the hash of what it wrote, and answers `UPDATE_DONE` status 5 if that
fails. (An ESP32 node checks it only at the start, over the hash the request gives, and after
`UPDATE_END` that what it wrote has that hash and that the slot (§20.5) still has the same signing key.) Nodes before 0.11.13 answer a 103-byte request with status 4, so the service sends them
the 39-byte form. Keys, the rule and the recovery path (BOOTSEL): `docs/ota.md` §9.

From 0.11.25 a flags byte may follow the signature (104 bytes). Bit 0: the owner confirmed going
back to an older version; the node then takes any version from 0.11.13 up instead of nothing
older than it runs or has run (status 6 below 0.11.13). Other bits are 0. The service sends the
byte only when going back; nodes before 0.11.25 answer a 104-byte request with status 4.

From 0.11.40, `UPDATE_READY` status 8 and `UPDATE_DONE` status 7 mean the node couldn't check
the signature (it was out of memory), so it refused the update; before, it said status 5. In
`UPDATE_READY` status 8 the chunk field is the node's largest free memory block in bytes (0 if
not known). The service sends `UPDATE_BEGIN` again, 2 s apart, up to 5 times.

### 9.2 Boards (firmware 0.11.16)

- `UPDATE_READY` status 7: this board takes no updates over the tunnel (the Pico W; its
  `NODE_BOARD` says so, and the service doesn't offer them).
- `UPDATE_DONE` status 6: the image was built for another board (its binary info's
  `pico_board` isn't the node's). The Pimoroni Pico Plus 2 W and the Pico 2 W are the same chip
  but differ in flash size, so the other's image would look for its storage in the wrong place.
  Nothing changes; the service checks the same before sending.

Test vectors (`protocol/vectors.txt`): `fwsig` lines, one signature each and whether it must
verify (a good one; a tampered image hash, wrong key, wrong version, wrong size, a bent and an
all-zero signature, which must not), and the frames `update_begin_signed` and
`update_begin_unsigned`.

## 10. Bluetooth on or off (firmware 0.9.2)

The Nodes page's "disable" switch turns a node's Bluetooth off, dropping every connection
through it; Wi-Fi and the tunnel carry on.

- `BLUETOOTH_SET` (0x7D), service → node: enabled u8 (0 = off, 1 = on). Any other length or
  value gets `ERROR` 2.
- `BLUETOOTH_STATE` (0x7E), node → service: enabled u8. Sent after every SYNC (after HELLO),
  in answer to every `BLUETOOTH_SET` (even when nothing changed), and when the console's
  `radio on|off` changes it.

The node keeps the setting in flash, so a disabled node stays disabled across restarts, before
the service has talked to it. The service also remembers it per node and sends `BLUETOOTH_SET`
when a node's `BLUETOOTH_STATE` disagrees with it.

## 11. Signal strength (firmware 0.9.5)

`LINK_QUALITY` (0x24), node → service: dev u8, rssi i8 (dBm, as the controller reports it
for that connection; 127 = not available). Once a second for each connected device, from
BTstack's `gap_read_rssi`. Feeds the window's Signal page. Older services ignore it.

`RADIO_WATCH` (0x27), service → node: seconds u8. The node sends `RADIO_STATS` once a second for that
long, from now; 0 stops it. The service repeats it while somebody has the window's Radio page open.
Without it the node counts nothing. Older nodes answer `ERROR` (unknown type), so the service sends it
from firmware 0.15.0 only.

`RADIO_STATS` (0x26), node → service, about once a second while asked. Older services ignore it. Counts only: no address of a device that isn't connected, and no content.

| Field | Size | Meaning |
|---|---|---|
| flags | u8 | bit 0: it listened for adverts, at least for a part of the period |
| period | u16 | ms since the last one |
| scan interval, scan window | u16 × 2 | it listens for the window of every interval, 0.625 ms each; 0 not known |
| adverts, senders | u16 × 2 | adverts heard (scan responses left out), and about how many devices sent them |
| silence | u16 | the longest time without an advert, ms |
| events, events behind | u16 × 2 | HCI events, and those after another in the same USB read (PC nodes; else 0) |
| count | u8 | connected devices; for each: |
| dev, map kind | u8 × 2 | the node's index; 0 no map, 1 the 37 LE channels, 2 the 79 Classic ones |
| interval | u16 | LE: the connection interval, 1.25 ms each; Classic: 0 |
| packets in, out; bytes in, out | u16 × 4 | ACL traffic from and to the device, headers included; stops at 65535 |
| map | 10 bytes | a bit per channel in use, channel 0 the lowest bit of the first byte |

A map is read from one device a second in turn (`HCI_LE_Read_Channel_Map`,
`HCI_Read_AFH_Channel_Map`).

### 11.1 Capturing connections (firmware 0.21.3)

`CAPTURE_START` (0x2C), service → node: seconds u16. The node sends `CAPTURE_STEP` for every step of a
Bluetooth connection for that long, from now; 0 stops it. The service sends it again to a node that
connects while a capture runs, and to nodes from firmware 0.21.3 only.

`CAPTURE_STEP` (0x2D), node → service: ago u16 (ms since it happened), lost u8 (steps before it that
didn't fit), kind u8, then its bytes, at most 24. Kind 1: an HCI event; 2: an HCI command; 3 and 4: an
L2CAP signal from and to the device, after the connection's handle (u16).

Which steps are sent is a fixed list (`firmware/src/bt_steps.c`): connection requests and their answers,
connections made, failed and ended, roles, authentication, encryption, whether devices can call, and the
opening of channels. Never a key, a passkey, a name, an advert or input: a step that carries a key is cut
off before it.

## 12. Pairing from the window (firmware 0.10)

Replaces the console's `scan` / `pair` for the window's Pair page, and keeps every node's
pairings the same (plan §3, §6). `addr` is 6 bytes, most significant first, as everywhere
else. `transport` is `TUNNEL_TRANSPORT_CLASSIC` or `_LE`; `addr_type` is the LE address type
(0 for Classic). Older nodes answer these with `ERROR` (unknown type); the service then
says the node needs firmware 0.10.

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x30` | `SCAN_START` | service → node | seconds u8 (1–60; 0 = default 20) |
| `0x31` | `SCAN_STOP` | service → node | — |
| `0x32` | `SCAN_RESULT` | node → service | transport u8, addr_type u8, addr[6], rssi i8, cod u24 (Classic class of device; 0 for LE), appearance u16 (LE; 0 if none), flags u8, name_len u8, name |
| `0x33` | `SCAN_DONE` | node → service | status u8: 0 time up, 1 stopped, 2 Bluetooth off, 3 busy pairing |
| `0x34` | `PAIR` | service → node | transport u8, addr_type u8, addr[6], flags u8 (§25; may be missing: 0) |
| `0x35` | `PAIR_PROGRESS` | node → service | addr[6], step u8: 1 connecting, 2 pairing, 3 reading the device, 4 connected |
| `0x36` | `PAIR_PROMPT` | node → service | addr[6], kind u8: 1 type this passkey on the device, 2 confirm this number, 3 enter the device's passkey; passkey u32 (0 for kind 3) |
| `0x37` | `PAIR_INPUT` | service → node | addr[6], kind u8: 1 accept, 2 reject, 3 passkey; passkey u32 |
| `0x38` | `PAIR_RESULT` | node → service | addr[6], status u8: 0 paired, 1 not found (scan again), 2 timed out, 3 refused or wrong passkey, 4 busy, 5 Bluetooth off, 6 cancelled, 7 table full |
| `0x39` | `BOND_DELETE` | service → node | addr[6]; disconnects the device and forgets it (Classic link key, LE bond, Switch 2 claim) |
| `0x3A` | `BOND_DELETED` | node → service | addr[6], status u8: 0 forgotten, 1 wasn't paired |
| `0x3B` | `BONDS_GET` | service → node | — |
| `0x3C` | `BOND_RECORD` | node → service | one bond, binary: see "`BOND_RECORD` layout" below |
| `0x3D` | `BONDS_END` | node → service | count u8 (records sent) |
| `0x3E` | `BOND_PUSH` | service → node | one `BOND_RECORD` payload; the node stores it (replacing one for the same address) |
| `0x3F` | `BOND_PUSHED` | node → service | addr[6], status u8: 0 stored, 1 table full, 2 malformed, 3 that device is being paired: not stored (firmware 0.13.3) |

- **Scan results:** one per device when first heard, again when its name is learned, and
  then at most once a second while its rssi changes by 3 dB or more. Flags bit 0: already
  paired on this node; bit 1: the advertisement says pairing mode (LE limited/general
  discoverable, or any Classic inquiry result).
- **Pairing:** only one `PAIR` at a time per node; a scan running on that node stops first.
  `PAIR_RESULT` always ends it (timeout 30 s, 60 s while a prompt waits). After 0 the
  device is connected and announced with `DEV_CONNECTED` as usual, and the node sends its
  new `BOND_RECORD` unasked.
- **Pairing a device that is paired already** makes new keys, never the old ones, and takes the
  old bond's place in a full table. The old bond goes when the device has connected, so a `PAIR`
  that doesn't get that far leaves it as it was. For an LE device paired by a private address it is
  found by its identity key (firmware 0.13.3), and the new `BOND_RECORD` has the identity address.
  From firmware 0.13.3 a device connected through the node is let go first (`DEV_DISCONNECTED`,
  within 3 s, or `PAIR_RESULT` 4) and then paired; before, it was answered 4. A `BOND_PUSH` for the
  device while it is paired, or one with other keys in the 5 s after, holds the old keys: it isn't
  stored, and answered `BOND_PUSHED` 3. After a `PAIR` that failed it is stored as usual.
- **Bonds:** the node sends every bond after `BONDS_GET`, and a new one after each pairing.
  The service keeps the master copy (secrets folder, never in logs or the window) and
  pushes records a node lacks after each SYNC, so a device paired in one room works in all
  of them. A record carries link keys: neither side logs its payload.
- **The service's part when a paired device is paired again:** the new record replaces the old
  one in the master copy and on every node; a node that was away and still lists the old one is
  pushed the new. Nodes other than the one that paired it get `DEV_DROP` (§16), so no link made
  with the old bond stays. While the pairing runs, the service pushes that node nothing for the
  device; after a `PAIR_RESULT` other than 0 and 4 it pushes the master copy's record, as the
  node's own may be gone. A push answered `BOND_PUSHED` 3 is sent again every few seconds until
  the node has a record.
- **Scan result fields:** `cod` is 3 bytes and `appearance` 2, both little-endian. `rssi` is
  127 when not known (a Classic inquiry result without one). Names are at most 64 bytes, cut
  at a UTF-8 character boundary; a Classic device whose inquiry response had no name is asked
  for it in the last 4 s of a scan of 10 s or more (and sent again if it answers).
- **Prompts and input:** a `PAIR_INPUT` for an address that isn't being paired is ignored.
  Kind 2 (reject) ends the `PAIR` at any time with status 6, also with no prompt waiting
  (the window's Cancel). Kind 1 (accept) answers a kind 2 prompt and kind 3 (passkey) a kind
  3 prompt; a kind 1 prompt (shown passkey) needs no answer.
- **`BOND_RECORD` layout** (and `BOND_PUSH`'s payload). The node never sends its identity
  this way. Keys are in the byte order BTstack stores them (as the console's `export` line
  prints them), not reversed; the service stores and returns them as they are.

  ```text
  0   1  transport          1 = Classic, 2 = LE
  1   1  addr_type          LE: 0 public, 1 random. Classic: 0
  2   6  addr               most significant byte first (an LE bond's identity address)
  Classic (25 bytes):
  8   1  link_key_type      0–8 (Core 5.3, Vol 4, Part E, 7.7.24)
  9   16 link_key
  LE (54 bytes):
  8   16 irk
  24  2  ediv               little-endian
  26  8  rand
  34  16 ltk
  50  1  key_size           7–16
  51  1  authenticated      0 or 1
  52  1  authorized         0 or 1
  53  1  secure_connection  0 or 1
  ```

  A record that is short, has another transport or has a field out of range is answered
  `BOND_PUSHED` 2 (malformed). The node refuses a bond that would push another device's out
  of its tables (16 Classic, 16 LE) with `BOND_PUSHED` 1, and a `PAIR` that would with
  `PAIR_RESULT` 7. `vectors.txt` has one record of each kind (`bond_record_le`,
  `bond_record_classic`, made-up keys), plus `scan_result`, `scan_result_classic`,
  `pair_prompt` and `node_settings`.

## 13. Node settings and actions (firmware 0.10)

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x7F` | `NODE_SETTINGS` | either | a list of (key u8, len u8, value) |

- Node → service: every setting the node supports, with its value, after SYNC (after
  `BLUETOOTH_STATE`) and after each change. Keys it doesn't list, the window hides.
- Service → node: the settings to change (any subset). The node stores them in flash,
  applies them, and answers with its full list. Unknown keys are skipped.
- Keys `0x80` and up are actions, not stored: the node does them and doesn't list them.
- A value of the wrong length or out of range is skipped like an unknown key. A list whose
  last entry is cut off is answered `ERROR` 2, and nothing in it is applied.

| Key | Setting | Value |
|---|---|---|
| `0x01` | Most devices at once | u8, 1–8 (default 8; firmware 0.10 allowed 1–7, default 4, and a node keeps a value it already stored). Over the limit, new connections are refused. Classic Bluetooth allows at most 7 active links per node; an 8th Classic device is refused by the controller (it can still be the 8th device if one of them is LE). |
| `0x04`–`0x08` | Choosing a room | see §14 (firmware 0.11) |
| `0x09`–`0x0A` | Pairing from the BOOTSEL button, unknown devices | see §17 (firmware 0.11.10) |
| `0x0B` | Find the service by its beacon | see §18 (firmware 0.11.11) |
| `0x0C` | The node's own status page | u8: 0 off (default from firmware 0.14.8), 1 on (default up to 0.14.7). Firmware 0.11.15, Wi-Fi nodes. Kept in flash only once it differs from the default, so a node whose page was never switched follows its firmware's default. A read-only page on port 80 of the node's Wi-Fi address (docs/gui-plan.md, "Small setup and status page on each node"). Anyone on the network can open it, so after firmware 0.15.0 it names neither the Wi-Fi network nor a device. Off closes the port; Wi-Fi setup from the BOOTSEL button (held 5 s) works either way. |
| `0x0E` | Kinds of device a handoff may move | see §14 (firmware 0.11.18) |
| `0x0D` | Room name for the node's own page | UTF-8, 0–32 bytes, no NUL (default empty: the page says "Blueteeth node <last 4 of the serial>"). Firmware 0.11.15. Stored in flash only when it changes. The service should send the node's name (its room) when it differs from what the node lists. Too long or containing a NUL: skipped. |
| `0x02` | Status light | u8: 0 off, 1 on (default), 2 quiet (firmware 0.11.18): off, with an 80 ms blink every 4 s. Identify, pairing (from the BOOTSEL button or the window), scans and the Wi-Fi setup network still blink it fast. The light is on the CYW43's GPIO (no PWM), so it is only written when it changes: two bus writes per quiet blink. Older nodes skip 2 as out of range and keep their value; the service only offers it from firmware 0.11.18. There is no error blink yet. |
| `0x03` | Bluetooth transmit power | i8 dBm, a step the chip supports; the node takes the nearest step and lists that. Listed only if supported: the CYW43439 has no documented command for it, so Pico nodes never list it. ESP32 nodes (firmware 0.11.31) list it: −12 to +9 dBm in 3 dB steps, +3 until changed; new LE connections take it, Classic after a restart. |
| `0x0F` | Light fitted | 5 bytes: kind u8 (0 the board's own LED, 1 one LED on a GPIO, 2 red/green/blue LEDs on three GPIOs, 3 a WS2812/SK6812 on one GPIO), GPIO u8 ×3 (in order red, green, blue for kind 2; unused `0xFF`), flags u8 (bit 0: lit when low, kinds 1–2; bit 1: red-green-blue byte order, kind 3; else green-red-blue). Default kind 0. Pico firmware 0.13.0 (ESP32 nodes don't list it). Skipped if this board can't use it: a pin the board uses (the console's GPIO 0–1, the radio chip's 23, 24, 25, 29; the Pimoroni's PSRAM 47), a pin past the chip's last, the same pin twice, two colours on one PWM output (GPIO n and n+16 below 32; on the RP2350B 32–47 share slices 8–11 in pairs), or no PIO state machine free. Applies at once. A fitted light shows the ATOM U's states (`firmware/src/light_plan.h`): a slow blue pulse standing by, flashing blue pairing (white for Identify), steady blue connected (dim green before firmware 0.17.3), three amber flashes with Bluetooth off; purple instead of blue on a console's node (§23); Quiet as key `0x02`. Firmware: `light.c` (PWM at 2 kHz; WS2812 by a PIO program built with the SDK's encoders). |
| `0x10` | Brightness of a fitted light | u8 %, 5–100 (default 100). Pico firmware 0.13.0. Scales the levels above, which are already dim at 100 % (the ATOM U's). |
| `0x11` | Bluetooth off without a server | u16 LE seconds, 5–3600 (default 30); 0 never. Firmware 0.14.0, Wi-Fi nodes. When no server has been linked, over USB or Wi-Fi, for this long (from start-up too), the node turns its Bluetooth off, so its devices connect in another room, and on again as soon as a server is (at its `SYNC`). It isn't the switch of §10: `BLUETOOTH_STATE` stays as it is, and flash isn't written. Pairing from the BOOTSEL button needs a server then. |
| `0x12` | USB port | u8: 0 a computer (default), 1 a game console (the controllers key `0x13` says, §23), 2 a computer, and the node is a Bluetooth controller (§27; firmware 0.26.0, the node restarts to and from it). Firmware 0.17.0; listed only by boards with feature bit 1 (§4.1). Counts from the next start. From 1 to 0 the node restarts 300 ms after answering. From 0 to 1 it doesn't (firmware 0.17.2; before, it did): a Switch 2 that has seen it as a computer's node ignores it until it's unplugged, so it's to be unplugged and plugged into the console anyway. A console's node has no tunnel or serial console on USB, so 1 is refused (`LOG` warning, value unchanged) unless the node is on Wi-Fi (before 0.17.2: unless the setting came that way). Other values are skipped. |
| `0x13` | A console's controllers | 14 bytes, firmware 0.20.0; listed where `0x12` is. What the USB port of a console's node shows (§23): u8 kind, u8 how many, then red, green and blue for each of four (only Pro Controllers have colours). Kinds: 0 wired Pro Controller (default, four), 1 Xbox 360 controller, 2 DualShock 3, 3 the Wii U's GameCube adapter, 4 the original Xbox's controller, 5 PlayStation Classic controller. At most four of 0, 1 and 3, and one of the others. A value out of range or an unknown kind is skipped. Counts from the next start: a change restarts a console's node 300 ms after it answers. |
| `0x80` | Identify | u8 seconds (1–30): blink the light fast |
| `0x81` | Restart | — : restart in 300 ms (after the answer is sent) |


## 14. Choosing a room (firmware 0.11)

Which node a device connects to when several hear it. The design, and what the service does
with these messages, is in `docs/room-choosing.md`; this section is the wire format and the
node's exact behaviour. `addr` is 6 bytes, most significant first; `addr_type` is the LE
address type (0 public, 1 random); `transport` is `TUNNEL_TRANSPORT_CLASSIC` (1) or `_LE`
(2); dBm values are signed bytes. Older nodes answer these with `ERROR` (unknown type) and
never send them: the service treats such a node as mode 0 and sends no `CONNECT`.

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x40` | `ARBITRATION` | service → node | mode u8: 0 node decides (first come), 1 service decides (LE) |
| `0x41` | `ADV_SEEN` | node → service | addr_type u8, addr[6], rssi i8, kind u8 (0 undirected, 1 directed to us, 2 Switch 2 wake-up), flags u8 (bit 0: bonded on this node) — 10 bytes |
| `0x42` | `CONNECT` | service → node | addr_type u8, addr[6] — 7 bytes |
| `0x43` | `CONNECT_FAILED` | node → service | addr_type u8, addr[6], status u8: 1 timed out (stopped advertising), 2 table full / over the device limit, 3 Bluetooth off, 4 not bonded here, 5 busy pairing — 8 bytes |
| `0x44` | `LINK_WEAK` | node → service | transport u8, addr[6], rssi i8 (average), seconds u8 (refused for) — 9 bytes |
| `0x45` | `HANDOFF` | node → service | transport u8, addr[6], rssi i8 (average), seconds u8 (cooldown) — 9 bytes |

**Node settings** (§13 keys, stored in flash, listed in every `NODE_SETTINGS`; a value out of
range is skipped like an unknown key):

| Key | Setting | Value |
|---|---|---|
| `0x04` | Weak link below | i8 dBm, −127–0 (default −85; 0 = never drop) |
| `0x05` | Refuse for | u8 seconds, 1–255 (default 10) |
| `0x06` | Hand off below | i8 dBm, −127–0 (default 0 = off; suggested −80) |
| `0x07` | Hand off after | u8 seconds, 1–60 (default 3) |
| `0x08` | Handoff cooldown | u8 seconds, 1–255 (default 30) |
| `0x0E` | Kinds a handoff may move | u8 bits, 0–0x0F (default 0x0F, all): bit 0 mice, bit 1 keyboards, bit 2 controllers, bit 3 other devices. Firmware 0.11.18 |

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x14` | `HANDOFF_OVERRIDES` | service → node | count u8 (0–32), then count × (addr[6], choice u8: 1 always, 2 never) — firmware 0.11.18 |

- **`ARBITRATION`.** A payload of any other value, or none, is answered `ERROR` 2 and changes
  nothing. Every SYNC puts the node back in mode 0, so the service sends `ARBITRATION` after
  each SYNC. The node also falls back to 0 by itself when its link to the service drops (no
  frame from the service over USB for 3 s and no network link up), checked every 250 ms and
  before each decision; it stays at 0 until the next `ARBITRATION` 1. Mode 1 only changes
  how LE devices connect: bonded LE devices and Switch 2 wake-ups are reported with
  `ADV_SEEN` and connected only on `CONNECT`. Classic devices, pairing (`PAIR`) and scans
  are unaffected.
- **`ADV_SEEN`** (mode 1 only). Sent for advertisements from LE devices bonded on this node
  and from Switch 2 controllers the node connects (claimed by `PAIR`, or paired with this
  node's address); nothing else is reported, so flags bit 0 is always set. `addr`/`addr_type`
  is the bond's identity address, as in `BOND_RECORD`: a device advertising with a private
  address is reported once the node has resolved it (the first report comes a few
  milliseconds later). Kind 1 is an advertisement directed at the shared address, kind 2 a
  Switch 2 controller's wake-up. Rate: a device not heard for 2 s is reported at once, then
  at most once per 100 ms per advertising address while it keeps advertising. A device
  connected to this node isn't reported. It is reported even while the node is at its device
  limit, or leaving the device alone after a handoff: the service skips such nodes or gets
  `CONNECT_FAILED`.
- **`CONNECT`** (any mode). `addr` is the identity address from `ADV_SEEN`. The node connects
  to the address it last heard the device advertise with (a private one, if so), or to `addr`
  if it hasn't heard it. Ignored if the device is already connected or being connected here.
  Answered at once with `CONNECT_FAILED`: 3 if Bluetooth is off or not running, 5 while a
  `PAIR` runs, 4 if `addr_type`/`addr` isn't an LE bond here (and isn't a Switch 2 controller
  this node connects), 2 at the device limit (§13 key 1) or with 4 `CONNECT`s already
  waiting. The node makes one LE connection at a time, so a `CONNECT` may wait behind
  another; if it isn't connected within 5 s of arriving, the attempt is cancelled and
  `CONNECT_FAILED` 1 sent. An attempt that fails sooner is also answered 1. So is, from firmware
  0.13.3, a device that connected but can't be used (it refuses the stored keys, or its HID service
  can't be read): the node drops it, and doesn't connect it by itself (in mode 0) for key `0x05`. On success the
  device is announced with `DEV_CONNECTED` as usual (after encryption and reading it). A
  connection that completes in the same instant as the 5 s cancel can still produce a
  `DEV_CONNECTED` after `CONNECT_FAILED`; the service takes the device as connected.
  `CONNECT` also ends a handoff cooldown for that device on this node (see below).
- **`LINK_WEAK`** (Classic, any mode, also without the service). Only for a device that
  connects to the node (a reconnecting Classic device pages the shared address); not for
  connections the node makes itself (`PAIR`), and never later in a session. From the moment
  the link is up the node reads its signal every 250 ms for 1.5 s (HCI Read RSSI) and
  averages the readings (rounded down). Below key `0x04`: it sends `LINK_WEAK` (average,
  seconds = key `0x05`), disconnects the device and refuses its connection requests for
  that long; the device was never announced. Otherwise, or with no reading at all, the device
  is kept and announced: `DEV_CONNECTED` waits for the check, so a Classic device appears at
  most about 1.5 s after its link comes up (the name and Device ID reads overlap it). Key
  `0x04` = 0 turns the check off. After the refuse time the node accepts the device again,
  so a device that only one node can hear is never locked out.
- **`HANDOFF`** (experimental; off while key `0x06` is 0). Uses the `LINK_QUALITY` readings
  (§11, once a second; 127 skipped). When the average of the last key-`0x07` readings is
  below key `0x06`, the node sends `HANDOFF` (transport, the device's address — an LE bond's
  identity address —, the average, seconds = key `0x08`), then disconnects it
  (`DEV_DISCONNECTED` follows). For the cooldown the node then refuses the device's Classic
  connection requests, and doesn't connect an LE device by itself (in mode 0); a `CONNECT`
  for it ends that early. It never hands the same device off twice within the cooldown (a
  device that came back keeps its link even if still weak), and needs key-`0x07` readings
  after each connection before the first handoff. The service sets key `0x06` to 0 on a node
  while no other connected node could take its devices (firmware 0.11, Bluetooth on).
- **Which devices a handoff may move** (firmware 0.11.18). The node gives each device a
  kind when it announces it, from the top-level collections of its report descriptor
  (HID 1.11 §6.2.2; Push/Pop followed, long items skipped, a descriptor cut short judged on
  what came before the cut). Its Device ID decides first: vendor 0x057E (Nintendo) or 0x28DE
  (Valve) → controller, since Switch 2 controllers describe a vendor-defined report and a
  Steam controller in lizard mode a keyboard and a mouse. Then Generic Desktop Gamepad
  (0x05) or Joystick (0x04) anywhere at the top → controller; else Keyboard (0x06) or Keypad
  (0x07) → keyboard; else Mouse (0x02) or Pointer (0x01) → mouse; else other. A device whose
  descriptor isn't known yet (no announcement) has no kind and is never handed off. A weak
  device is then handed off if its `HANDOFF_OVERRIDES` choice is always; never if it is
  never; otherwise if its kind's bit is set in key `0x0E`. A device kept by this logs "signal
  … is weak, but it stays: …" once until its signal recovers. Key `0x06` = 0 still turns
  handoff off for every device. The service classifies with the same rules:
  `hid-kind-vectors.txt` holds descriptors with their expected kinds, and the decision table,
  for both test suites.
- **`HANDOFF_OVERRIDES`.** Devices whose owner chose Always or Never, kept in RAM: each list
  replaces the last one whole (an empty list clears it), and a restart clears it, so the
  service sends it once a session after the node lists key `0x0E` (which is how it knows the
  node takes it) and again whenever a choice changes. At most 32 entries, one per bond; the
  service sends them in address order and drops any beyond 32. A list that is cut short or
  says more than 32 is answered `ERROR` 2 and changes nothing; a choice other than 1 or 2 is
  treated as no choice. Older nodes answer it with `ERROR` (unknown type), and the service
  doesn't send it to them: such nodes move every device while key `0x06` is on, and the
  window says so on a device's page.
- **Disconnect reason.** BTstack disconnects with HCI reason 0x13 (remote user terminated);
  it has no way to choose another. `LINK_WEAK` and `HANDOFF` are sent before the disconnect,
  so the service knows why before `DEV_DISCONNECTED` arrives.
- **Refused Classic connections** are rejected with HCI reason 0x0E (rejected for security reasons;
  BTstack's for any refused request), the same as over the device limit.
- `vectors.txt`: `arbitration`, `adv_seen`, `connect`, `connect_failed`, `link_weak`,
  `handoff`, and `node_settings_room` (a full settings list with keys 0x04–0x08);
  `handoff_overrides`, `handoff_overrides_empty` and `node_settings_kinds` (key 0x02 = 2,
  key 0x0E) for firmware 0.11.18. `hid-kind-vectors.txt`: `kind` lines (descriptor, Device
  ID source and vendor, expected kind) and `move` lines (kind, key 0x0E, choice, moves).

## 15. The shared identity (firmware 0.10.1)

Copies the shared identity (plan §3.1: the public address every node uses, and the LE root
keys IR and ER) from node to node through the service, replacing the console's
`export`/`import` (docs/gui-plan.md §9, "Copy the shared identity automatically"). Older nodes
answer these with `ERROR` (unknown type). Addresses are 6 bytes, most significant first.

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x46` | `IDENTITY` | node → service | active[6], factory[6], flags u8, bonds u8 (14 bytes). No keys. |
| `0x47` | `IDENTITY_GET` | service → node | — |
| `0x48` | `IDENTITY_RECORD` | node → service | address[6], ir[16], er[16] (38 bytes), or empty while the keys aren't ready. KEYS: never log. |
| `0x49` | `IDENTITY_PUSH` | service → node | address[6], ir[16], er[16] (38 bytes). KEYS: never log. |
| `0x4A` | `IDENTITY_PUSHED` | node → service | status u8: 0 stored and applied, 1 stored (applies when Bluetooth is switched on), 2 malformed, 3 busy pairing |

- **`IDENTITY`** is sent after every SYNC (right after `NODE_SETTINGS`), after every
  `IDENTITY_PUSH` (after `IDENTITY_PUSHED`), and whenever its content changes while the
  service is connected: the keys becoming ready (checked once a second until they are), or
  the bond count changing through the tunnel (sent within about 200 ms of a `BOND_PUSHED`,
  `BOND_DELETED` or `BOND_RECORD`; changes made on the console show at the next SYNC).
  - `active`: the address the node's Bluetooth uses when it's on: the imported shared
    address, or the factory one if none was imported. Reported the same while Bluetooth is
    switched off or restarting. A software node reports the address its adapter really has: its
    own for the first seconds after a start, and for as long as the adapter won't take the shared one.
  - `factory`: the board's own address (its Wi-Fi MAC + 1), which it uses with no identity
    imported.
  - `flags` bit 0: a shared identity is imported (stored on the node), even one equal to
    the factory address. Bit 1: IR and ER are stored. A board that has never started
    Bluetooth and had nothing imported has no keys yet (the stack makes random ones the
    first time it starts); `IDENTITY` is then sent again once they are.
  - `bonds`: Classic plus LE bonds stored on the node (the identity itself not counted),
    at most 255.
- **`IDENTITY_GET`** is answered with `IDENTITY_RECORD`: the identity this node would hand
  on, i.e. `active` with the stored IR and ER (the factory address and the node's own keys
  if nothing was imported). While flags bit 1 is clear the answer has an empty payload;
  ask again after an `IDENTITY` with bit 1 set.
- **`IDENTITY_PUSH`** stores the identity, as the console's `import` of an identity line
  does, and makes it take effect:
  - Bluetooth on: the node restarts Bluetooth (every connection drops; devices reconnect
    under the new identity). Status 0.
  - Bluetooth switched off (§10): stored only; it applies when switched on. Status 1.
  - Bluetooth not started yet (a SYNC answered during start-up): stored, and start-up uses
    it. Status 0.
  - Pushing the identity the node already uses (same `active` address, IR and ER) changes
    nothing: status 0, no restart. A software node whose adapter still has another address
    (`active` says so) tries to change it again.
  - Status 2: shorter than 38 bytes, or an all-zero address; nothing stored. Also used if
    flash refuses the write (a `LOG` error says so).
  - Status 3: a `PAIR` is running; nothing stored. Push again after its `PAIR_RESULT`.
  - The node's own bonds stay stored, but LE devices bonded under the old keys, and any
    device bonded to the old address, need pairing again: the service asks before pushing
    to a node that has bonds of its own (`bonds` > 0).
- **Key bytes** are in the order BTstack stores them (as the console's `export` line prints
  them), not reversed; the service stores and returns them as they are. Neither side logs
  `IDENTITY_RECORD` or `IDENTITY_PUSH` payloads; the node wipes its send buffers after an
  `IDENTITY_RECORD`.
- `vectors.txt`: `identity`, `identity_get`, `identity_record`, `identity_push`,
  `identity_pushed` (made-up keys).

## 16. Reconnect a device over Bluetooth (firmware 0.11.1)

The window's "Reconnect Bluetooth" button: the node drops its link to a device but keeps the
pairing, so the device reconnects as it would after walking out of range, to this node or
another (§14 decides which).

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x4B` | `DEV_DROP` | service → node | addr[6]: the device's address (an LE bond's identity address also matches its private one) |
| `0x4C` | `DEV_DROPPED` | node → service | addr[6], status u8: 0 dropped, 1 not connected on this node |

- `DEV_DISCONNECTED` follows a dropped link (usually reason 0x16, this side ended it). The
  service, which asked for it, holds the virtual controller for the grace period (§14) whatever
  the reason, so a game keeps it.
- No cooldown: unlike `HANDOFF`, the node takes the device back if it reconnects there.
- BTstack can only end a link with reason 0x13; a controller that powers off on that,
  instead of reconnecting, needs a press of its home button. The window says so.
- Nodes before 0.11.1 ignore `DEV_DROP` (an `ERROR` for an unknown type); the service offers
  the button only for devices on 0.11.1 or later.
- `vectors.txt`: `dev_drop`, `dev_dropped`.

## 17. Pairing from the BOOTSEL button, and unknown devices (firmware 0.11.10)

Two ways to pair without the Pair page's scan: a press of a node's BOOTSEL button, and saying yes
when a device that isn't paired tries to connect. Both end in the same pairing as `PAIR` (§12), and
are reported the same way, unasked: `PAIR_PROGRESS`, `PAIR_RESULT`, then the new `BOND_RECORD`, so
the service keeps the bond and copies it to the other nodes. `addr` is 6 bytes, most significant
first.

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x4D` | `UNKNOWN_DEVICE` | node → service | transport u8, addr_type u8, addr[6], cod u24 (Classic class of device; 0 if not known, and for LE), appearance u16 (0 if none), seconds u8 (how long the node waits for the answer), name_len u8, name — 15 bytes plus the name |
| `0x4E` | `UNKNOWN_ANSWER` | service → node | addr[6], answer u8: 0 refuse, 1 allow — 7 bytes |

**Node settings** (§13 keys, stored in flash, listed in every `NODE_SETTINGS`; a value out of
range is skipped like an unknown key):

| Key | Setting | Value |
|---|---|---|
| `0x09` | Pair from the BOOTSEL button | u8: 0 off, 1 on (default) |
| `0x0A` | Unknown devices that try to connect | u8: 0 refuse (default), 1 ask the owner |

- **The BOOTSEL button.** Read every 100 ms while the node runs (not while it receives a firmware
  update: reading it pauses flash access for a few microseconds). A short press (released within
  2 s) looks for 20 s, like a scan, and pairs the first device found that is in pairing mode, isn't
  paired on this node already, and looks like an input device: a Classic device of the
  Peripheral major class (keyboards, mice, gamepads) that answers the inquiry, or an LE device
  advertising connectable and discoverable (limited or general) with the HID service (`0x1812`)
  or a HID appearance (`0x03C0`–`0x03FF`). A press held 2 s stops the looking, or the pairing the
  button started (`PAIR_RESULT` 6); it leaves a `PAIR` from the window alone. Held 5 s (firmware
  0.11.15, Wi-Fi nodes) it also opens the Wi-Fi setup network, if no network is stored or the
  stored one hasn't been joined for 3 minutes (docs/gui-plan.md, "Small setup and status page on
  each node"); that part doesn't depend on key `0x09`. Held 10 s (firmware 0.17.0) on a node
  whose USB port is a console's (§13 key `0x12`), it makes it a computer's again, and the node
  restarts; from firmware 0.17.2 it also makes a computer's a console's, as the key does. The light
  confirms it, even when it's off: out for 1 s, three quick flashes for a computer or five for
  a console, out for at least 1 s (from 0.17.4). Nothing if it was refused. The node also sends its settings. The shorter holds still happen on the way. The light blinks fast
  while it looks and pairs, even when the status light is off. A press does nothing with key
  `0x09` off, with Bluetooth off, at the device limit, or while a pairing runs. A scan the service
  started stops (`SCAN_DONE` 1), and a `PAIR` arriving while the button looks stops the looking
  and goes ahead. The button's pairing has no window to show a prompt to: a number to compare is
  accepted, as Just Works is, and a device that wants a passkey typed (some keyboards) fails;
  pair those from the window. It works without the service too: its bond reaches the service at
  the next `BONDS_GET`.
- **Unknown devices.** A device is unknown on a node that has no bond for it (and isn't pairing
  it). From firmware 0.13.3 a Classic device the node does have a bond for counts as one if it asks
  to pair anew: it lost its key, or is another device using that one's address. It is refused, or
  asked about, by the same setting, and the old bond stays unless the owner allows it. A device that
  lost its key can always be paired from the window (`PAIR`). Classic: its connection request is refused (HCI reason 0x0E, rejected for security
  reasons; firmware before 0.11.10 accepted it and paired it by Just Works). LE: the node never
  connects to it; only an advertisement directed at the node's address counts as trying, after
  resolving a private address against the node's bonds fails.
  - With key `0x0A` = 1, the service connected, no pairing running and no other device being
    asked about, the node asks instead: Classic devices are let in, and held when they ask to
    pair (PIN, confirmation or passkey request), then `UNKNOWN_DEVICE` is sent with the class of
    device from the connection request and the name if the node has read it; LE devices are sent
    with no class, appearance or name (a directed advertisement carries none). The node waits up
    to `seconds` (20) for `UNKNOWN_ANSWER`.
  - Allow: Classic pairing carries on over the held link (a prompt, if the device shows a number
    or wants a passkey, goes to the window as `PAIR_PROMPT`, answered with `PAIR_INPUT`); LE is
    connected to and paired as `PAIR` does. Then `PAIR_PROGRESS`, `PAIR_RESULT` and `BOND_RECORD`
    as for `PAIR`. An allow the node can't act on is answered `PAIR_RESULT`: 4 busy, 7 table full,
    1 the Classic link has gone, 2 nothing is being asked about that address any more.
  - Refuse, or no answer in time: the request is turned down and a Classic device disconnected,
    as without asking; the same device isn't asked about again for 60 s (refused at once). A
    device that leaves while asked about ends the question; its next try asks again.
  - From firmware 0.11.12: a node at its device limit doesn't ask (an LE device is ignored, as
    without asking), and an Allow that the node then can't pair (busy, table full, can't
    connect) counts as a refusal for the 60 s. A Classic device let in that hasn't asked to pair
    within 20 s is disconnected. Each Classic connection request let in is kept by its address
    until its connection completes, so two devices connecting at once can't swap places; a
    Classic link that completes without one (and isn't a bonded device, or one being paired from
    the window) is disconnected, and refused any pairing it asks for meanwhile.
  - Apart from this, the service holds a keyboard, mouse or other passed-through device that a node
    announces and nobody approved (docs/clustering.md, "Devices a node announces"). No message is
    needed for that; a refused one gets `DEV_DROP`.
  - Never allowed without an answer: the node doesn't announce an unknown Classic device that
    the owner didn't allow, even if it got that far.
  - `UNKNOWN_ANSWER` with a payload under 7 bytes or another answer is answered `ERROR` 2. Older
    nodes answer it `ERROR` 1 and never send `UNKNOWN_DEVICE`; the service sends keys `0x09` and
    `0x0A` only to nodes that list them.
- `vectors.txt`: `unknown_device`, `unknown_device_le`, `unknown_answer` and
  `node_settings_pairing`.

## 18. Finding the service when its address changes (firmware 0.11.11)

A node calls the address `NET_SETUP` gave it (§8). When the PC gets a new address (DHCP), the
service's **beacon** tells its nodes the new one. Only a node that can't reach the service
listens to it, and only a beacon made with that node's own key counts, so nobody else on the
LAN can move a node or learn anything from one.

**The beacon.** While discovery is on, every 2 s, the service sends one UDP datagram per node
key it holds to each of its IPv4 networks' broadcast address (such as `192.168.1.255`), port
**47131**, from its address on that network (the address goes in the beacon). Loopback,
link-local, point-to-point and virtual adapters (hypervisors, containers, VPNs) are skipped; if
the interfaces can't be listed, it goes to `255.255.255.255` from the address the PC would reach
the LAN from. Each is 39 bytes, integers little-endian:

| Offset | Bytes | Field |
|---|---|---|
| 0 | 4 | `RMBB` |
| 4 | 1 | beacon version, 1 |
| 5 | 2 | the service's port (the TCP port of §8), u16 |
| 7 | 4 | the service's IPv4 address, a.b.c.d: the address of the interface it was sent from |
| 11 | 4 | timestamp, u32: seconds on the service's clock (Unix time) |
| 15 | 8 | nonce, random for every beacon |
| 23 | 16 | tag: the first 16 bytes of HMAC-SHA256(K_disc, serial ‖ bytes 0–22) |

- `K_disc` = HMAC-SHA256(node key, `roamba discovery`), the node key being the 32 bytes of
  `NET_SETUP`. A key used only for beacons: a beacon never reveals or uses the session keys.
- `serial` is the node's 16-character serial as in the hello (§8, ASCII hex). It is part of
  the tagged bytes but **not sent**: a beacon names no node. A node tells its beacons from
  other nodes' by the tag alone (one HMAC per beacon; there are few nodes).
- One beacon per node per address, so a node is sent its own every 2 s. A beacon for a node
  that isn't listening is ignored.

**Which beacons a node accepts.** A node with key `0x0B` on (the default), set up by
`NET_SETUP`, on Wi-Fi and not on USB to the service, whose encrypted link has been down for at
least **10 s** (since it was last connected, or, from firmware 0.17.3, since Wi-Fi came up if that was later;
before, since start-up; from 0.17.5 it calls the address it has several times in those 10 s, giving up on each
try after 1.5 s), checks each datagram on port
47131. Anything else it drops without checking. It accepts a beacon only if all of these hold:

1. It is exactly 39 bytes, starts `RMBB`, has version 1, a port other than 0, and an address
   that isn't `0.x.x.x`, `127.x.x.x`, or `224.0.0.0` and up (multicast, reserved, broadcast).
2. Its tag matches the one the node works out with its own key and serial (compared in
   constant time).
3. It is fresh: its timestamp is at least that of the last beacon the node accepted **from that
   server** (told by its slot and the address in the beacon; the last 8 are remembered), and, at
   the same timestamp, its nonce is a different one. From a server it doesn't remember, at most
   an hour before the newest timestamp accepted from any. The newest is kept in flash with every
   address stored, so older beacons are refused after a restart too. (Before firmware 0.18.1
   there was one last timestamp for all servers, so one whose clock was behind another's was
   refused for as long as it was behind.) A `NET_SETUP` forgets them (the next
   service's clock may be behind). There is no limit on how far ahead a beacon is dated. (Firmware
   0.11.12 to 0.11.36 refused one dated more than a day ahead of the last; an old beacon replayed
   just after a restart then kept the genuine ones out for as long as it was old.) A beacon dated
   far ahead can only be made with a stolen key, and the `NET_SETUP` that replaces the key
   forgets it.
4. The node checks at most 256 well-formed datagrams a second (exactly 39 bytes, passing rule
   1), and at most 16 a second from any one source address; the rest are dropped unchecked.
   Malformed datagrams cost nothing and don't count (firmware 0.11.11: 16 datagrams a second,
   all counted, so any host on the LAN could starve the genuine beacons). The source address
   is used only for this limit.

An accepted beacon whose address or port is what the node already has changes nothing. One
with another address or port is **the service moved**: the node logs `[net] service moved to
a.b.c.d:port`, stores the address and port in place of the old ones (the same flash record as
`NET_SETUP`; the key is never changed by a beacon), and connects there at once. Flash is
written at most once a minute: a second move within the minute is used at once and stored when
the minute is up. The UDP source address is not authenticated: it is used only for rule 4's
limit, never as the service's address.

**Node setting** (§13):

| Key | Setting | Value |
|---|---|---|
| `0x0B` | Find the service by its beacon | u8: 0 off, 1 on (default). Off, the node has no UDP socket open on 47131. |

The node's console `net` line counts beacons accepted, beacons that moved it, and datagrams
refused.

**Security notes.**

- A node that is connected ignores beacons entirely, so a beacon can't move a working node.
- Without the node key, nobody can make a beacon the node accepts; a node's tag says nothing
  about its key or serial. What a beacon shows anyone on the LAN is what any packet from the
  service shows: its address and port, and how many nodes it has keys for (beacons per round).
- A beacon recorded earlier and replayed is refused once the node has accepted a newer one
  (rule 3). A node that has accepted none since its last `NET_SETUP` would accept an old
  beacon replayed while its link is down. It would then call that old address, where no one
  can finish the handshake without the key (§8), until the service's next beacon, which is
  newer, moves it back: a delay, never a takeover.
- The service's clock going backwards (more than the gap since the last accepted beacon)
  makes its nodes refuse beacons until it catches up; a `NET_SETUP` over USB clears that, as it
  clears a beacon dated far ahead that a node accepted (rule 3).

**Test vectors.** `discovery-vectors.txt`, read by the firmware's host test and the service's
Rust test. All hex; numbers decimal:

```text
kdisc  <node key> <K_disc>
beacon <name> <serial> <node key> <a.b.c.d> <port> <timestamp> <nonce> <beacon>
reject <name> <serial> <node key> <beacon>
```

A `beacon` line must encode to exactly those bytes and be accepted by that node with those
fields; a `reject` line must be refused by rules 1 and 2 (tampered, another node's, wrong size,
wrong magic or version, port 0, or an address no service can have).

## 19. Several Blueteeth computers (service only, no firmware change)

One computer, **main**, owns the nodes. Another computer running the service can **join**
it; main then connects to the joined computer's node listener (§8, TCP port `network.port`,
47130 by default) **as if it were a node**, and plays the devices routed there through it
(docs/multi-computer.md). Nodes never see any of this.

### 19.1 Joining (`PEER_JOIN`)

The joined computer's window shows a **join code**: 20 characters of Crockford base32
(`0-9A-Z` without `I L O U`; 100 random bits), shown in five groups of four, such as
`KQ7M-2XPA-9RTV-HC4D-W8NB`, with its LAN address and port. A code is valid for 10 minutes and
one use; opening a new one voids the old one. Typed codes ignore dashes, spaces and case, and
read `O` as `0` and `I`/`L` as `1`. In what follows `code` is the 20 characters in capitals
without dashes, used as the HMAC key.

Main connects to the joined computer's listener and the two exchange, main's steps within 5 s
each, and the whole exchange within 10 s on the joined computer's side. This is join version 2:
each side adds an ephemeral X25519 public key (Em, Ej; 32 bytes each, from 32 fresh random
bytes), and the sealing keys depend on their shared secret Z as well as the code, so a code that
leaks later, with a recording of the join, doesn't give the link key away. Join version 1 (no
X25519 step) is refused: the joined computer closes the connection.

| Step | Way | Bytes | Content |
|---|---|---|---|
| 1 | main → joined | 53 | `RMBJ`, version 2, main nonce Nm (16, random), Em (32) |
| 2 | joined → main | 17 or 49 | status, joined nonce Nj (16, random); if status 0, Ej (32) |
| 3 | main → joined | 32 | main proof = HMAC-SHA256(code, `roamba join v2 main` ‖ Nm ‖ Nj ‖ Em ‖ Ej) |
| 4 | joined → main | 1 or 33 | status; if 0, joined proof = HMAC-SHA256(code, `roamba join v2 joined` ‖ Nm ‖ Nj ‖ Em ‖ Ej) |
| 5 | main → joined | record | sealed with K_m2j: main id (16) ‖ link key (32) ‖ name length (1) ‖ name ‖ listener port (u16 LE, optional) |
| 6 | joined → main | record | sealed with K_j2m: status 0 (1) ‖ joined id (16) ‖ name length (1) ‖ name |

- `RMBJ` is how the listener tells a join from a node's hello (`RMBA`).
- Z is X25519(main's ephemeral secret, Ej) = X25519(joined's ephemeral secret, Em). Either side
  closes the connection if Z is all zeros (a low-order public key). Both wipe their ephemeral
  secret, Z and the sealing keys once used. The proofs cover both public keys, so neither can be
  swapped without the code.
- Status in step 2: 0 go on, 1 no join code is open (none, used or expired), 2 joining is
  locked; anything but 0 and the joined computer closes the connection.
- Status in step 4: 0 the code is right (the code is used up at once), 1 wrong, 2 locked. Both
  proofs are checked in constant time. **Three wrong codes from one address** lock joining for
  that address for **10 minutes**; the code stays open for others. **Twenty wrong codes** from
  all addresses while a code is open lock joining for everyone for 10 minutes and void the code
  (a new code can be made after the lock). An address locked stays locked when a new code is
  made. Main sends nothing secret until it has checked the joined proof.
- Main refuses a join whose step 6 gives the id of a computer it has joined already ("That
  computer is already joined; remove it first"), keeping the one it has; it would otherwise
  replace that computer's key and address unseen.
- Steps 5 and 6 are records as in §8 (u16 LE length, ChaCha20-Poly1305 ciphertext and tag,
  nonce = record count 0 as u64 LE and four zero bytes, no associated data), with
  K_m2j = HMAC-SHA256(code, `roamba join v2 m2j` ‖ Nm ‖ Nj ‖ Z ‖ Em ‖ Ej) and
  K_j2m = HMAC-SHA256(code, `roamba join v2 j2m` ‖ Nm ‖ Nj ‖ Z ‖ Em ‖ Ej): one key per
  direction.
- A computer's **id** is `RC` and 14 hex digits in capitals (7 random bytes), made once per
  computer and kept. It can't be a node serial (those are hex). Names are UTF-8, at most 64
  bytes, control characters removed.
- The **link key** is 32 random bytes made by main for this joined computer. **Both ways
  (clusters):** each side stores it as the other's node key (`node-<id>.key`, to let it in)
  and as `computer-<id>.key` (to link to it), and each links to the other as a node (§19.2):
  two connections per pair, one dialled by each side. Main's step 5 gives its listener port;
  the joined computer links back to the address the join came from on that port (without
  one, on its own listener port), and follows main to a new address when main links in from
  one. Codes and keys are never logged or shown again.
- Removing the other computer, on either side, deletes the key there.

### 19.2 A computer as a node

Since clusters, both computers of a pair do this toward each other (§19.1); "main" below is
whichever side dialled. A device that arrives from a computer always plays on the computer it
arrived at: it is never sent on to a third (no chains). Main connects with the §8 hello, link version 2 (the joined computer refuses version 1 from a
computer id), its id as the serial, and the link key; reconnects with backoff (1 s doubling to
15 s). Over the link it is a node with firmware **0.11.11**:

- It answers `PING` with `PONG` and `SYNC` with `HELLO` (protocol 1, firmware 0.11.11, max
  devices 32) and a `DEV_CONNECTED` for every device routed there, then sends
  `DEV_CONNECTED`, `INPUT_REPORT`, `REPORT_REPLY`, `LINK_QUALITY`, `DEV_DROPPED` and
  `DEV_DISCONNECTED` for those devices. A device's `dev` is main's number for it on this link,
  not the node's. It sends `PING` every second itself (the service answers a node's `PING`
  with `PONG`) for the round trip.
- From the joined computer it takes only `OUTPUT_REPORT` and `GET_REPORT` for devices routed
  there (forwarded to the real node, `dev` mapped back), `DEV_DROP` for the address of a device
  routed there, `PING`, `PONG` and `SYNC`. Any other frame is answered `ERROR` 1 (unknown
  type); an output for any other device `ERROR` 3 (no such device). In particular `NET_SETUP`,
  `WIFI_SETUP`, `WIFI_CHANGE`, firmware updates, pairing, bonds, identity, node settings and Bluetooth on/off
  never reach a node from a joined computer.
- The joined computer treats main as a node with no new powers, and knows it by its id: it
  sends it no bonds or identity, no room choosing, no firmware update, and doesn't list it as a
  node. With "Allow nodes over Wi-Fi" off, its listener runs only while a join code is open or
  a main uses it, and lets in only mains.
- Either side closes a link that brings nothing for 5 s.

### 19.3 Test vectors

Join version 2, computed by the service (`service/cluster/src/computers/join.rs`, `x25519-dalek`) and
checked by `protocol/check_link_v2.py` (plain Python from the RFCs). All hex unless quoted.

```text
code            "KQ7M2XPA9RTVHC4DW8NB"
main nonce      c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0
joined nonce    d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0
main secret     c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1
joined secret   d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1
main public     42575d5c8a93833255e09f04054a4f6246d36ed163c1c7f80c1fc9a58a0e912d
joined public   7e698e6c04ff7ce65a05c6e5c1d0338782d223c6390db21ab9c72416c00eef6d
shared          6a94f808016c2ff7cd58f91a45b9513ba3ea239a066e2eb73e10a8a73db16d08
main proof      5a179a7bb5e517e998d428819a1a88b34957f0eb5e909365f4d4061de97612ee
joined proof    c89e37f3726d45a5cfc76bedf840910d44246e4bee974ad23bf6c6628dd9ce09
K_m2j           47d82a652595cfe0389cfe74d1a765bcdd913b5f5bb9b9ebe6f5b98de1433257
K_j2m           0a5241b324f77027257d5c972486c29f0a368284163095cceea6d5ad5ae693b0
step 5 record   4c00a5c4cae0841def1e853d0caa842cdbd4588bb477de00b883fb0d344ce07d1d1d21e325e2984df08335fbac2cf21468aef7b39f1fa4f1733feb5fb99a990c924bf9c23e6896b1db87e33bc596
step 6 record   2600a5da6c7b3e40adb4a84e9d5f737602ca8a08e7ca1b1ecb23fa71f19d66c2900043b5be33d198
```

Step 5's plaintext is main id `"RC0123456789ABCD"`, link key `42` × 32, name `"Living room"`;
step 6's is status 0, joined id `"RCFEDCBA98765432"`, name `"Desk"`. Both records are the
first in their direction (counter 0), length prefix included.

## 20. Key slots (firmware 0.12.0)

A node trusts up to **8 key slots** instead of one key, so several Blueteeth servers can each
reach it with their own key, and any of them can disable a slot that was lost or compromised
without USB (design: `docs/clustering.md`). Every integer is little-endian. Nothing in this
section is ever logged by either side except slot numbers, states and fingerprints.

**A slot**, on the node: a state (`0` empty, `1` in use, `2` disabled), a **link key** (32
bytes: the node's key for that slot, used as §8's node key), a **signing public key** (65
bytes, SEC1 uncompressed P-256: the key that slot's updates are signed with, §9.1), a change
counter (u32, +1 at every change to that slot), who made the last change (a slot number, or
`0xFE` for USB), and, for a disabled slot, the first 8 bytes of SHA-256 of the link key it had
(the key itself is wiped). On the server side a slot is a signing key
pair and, for each node, that node's link key for the slot: 32 random bytes made when the slot is
filled on that node, never derived from the serial (a USB device giving a real node's serial must
never be handed that node's key, §8), so a link key read out of one node opens no other.

**Stored** as one flash record per slot (BTstack TLV tags `BTs0`–`BTs7`, on both boards, as the
§8 key is), written whole; a record that doesn't parse reads as empty.

**Moving from one key (first start of 0.12.0).** A node set up by `NET_SETUP` before 0.12.0
puts its key in slot 0, in use, with the signing public key built into the firmware; the old
record stays where it was, unused, so going back to older firmware still works. This happens
once: a node with any slot's record, a disabled one's included, never takes the old key again. A
node with no key has every slot empty.

**Which signing keys count.** An update is checked against the signing public key of the slot
its `UPDATE_BEGIN` names (below), which must be in use. While **no slot is in use** (a node
never set up), the key built into the firmware counts, as before 0.12.0.

### 20.1 Setting up over USB: `NET_SETUP` with a slot

`NET_SETUP` (0x70, §8) may be **104 bytes**: the 38 bytes before (link key [32], IPv4 [4], port
u16), then the slot number (u8, 0–7) and that slot's signing public key [65]. The node fills
that slot (in use, change by `0xFE`) and stores the address. The 38-byte form fills slot 0 and
keeps slot 0's signing key (the built-in one if it had none). `NET_SETUP` stays USB-only, and
USB can change any slot, disabled ones included.

### 20.2 Link version 3

The hello (§8) carries link version **3**; the rest of it, and the node's ephemeral public key
after it, are as in version 2. The service answers 49 bytes: its nonce [16], its ephemeral
public key [32], then the **slot number** (u8) it holds. The node refuses (closes) if that slot
isn't in use. Otherwise the session keys are HMAC-SHA256(link key of that slot, label ‖ node
nonce ‖ service nonce ‖ Z ‖ Pn ‖ Ps ‖ slot), labels `blueteeth v3 n2s` and `blueteeth v3 s2n`;
everything else is version 2's (records, first `PING`, the all-zero Z check, wiping).

- A node on 0.12.0 sends version 3 and never falls back. A service answers version 3 only once it
  supports slots; servers learn it before 0.12.0 is offered to nodes.
- The service keeps its §8 note per node (`node-<serial>.v2`) as "version 3 seen", and from
  then refuses lower versions from that node.
- The link's slot is the slot the node checks slot changes and updates against (20.4, 20.5).

### 20.3 Beacon version 2

A version 2 beacon (§18) is **40 bytes**: `RMBB`, version `2`, the **slot number** (u8), then
port, address, timestamp and nonce as in version 1 (each one byte further on), and the 16-byte
tag: the first 16 bytes of HMAC-SHA256(K_disc, serial ‖ bytes 0–23), with K_disc =
HMAC-SHA256(that slot's link key, `blueteeth discovery`). A node checks a version 2 beacon only
against the slot it names, which must be in use: one HMAC per beacon, as before. Freshness
(timestamp and nonce, §18 rule 3) is per server: per slot and address. A version 1 beacon is checked
against slot 0's link key with version 1's K_disc, so a service from before 0.12.0 can still
move a node.

### 20.4 Changing slots

| Type | Name | Direction | Payload |
|---|---|---|---|
| `0x90` | `SLOTS_GET` | service → node | — |
| `0x91` | `SLOTS` | node → service | link slot u8 (`0xFE` on USB), then 8 × 22 bytes: state u8, counter u32, changed by u8, link key fingerprint [8], signing key fingerprint [8] |
| `0x92` | `SLOT_SET` | service → node | slot u8, link key [32], signing public key [65] (98 bytes). KEYS: never log. |
| `0x93` | `SLOT_DISABLE` | service → node | slot u8 |
| `0x94` | `SLOT_RESULT` | node → service | slot u8, status u8, counter u32 |

- Fingerprints are the first 8 bytes of SHA-256 of the key (all zeros for an empty slot; for a
  disabled slot, of the link key it had, and zeros for the signing key).
- `SLOTS` is sent after every `SYNC` (after `IDENTITY`), after every `SLOT_RESULT`, and in
  answer to `SLOTS_GET`.
- **Who may change slots** (owner, 2026-12-17): over USB, anyone; over Wi-Fi, the service on the
  link, whose slot is in use, can set or disable **any** slot, its own included.
- `SLOT_SET` fills the slot (in use), counter +1, changed by the link's slot. It is refused if
  the link key is all zeros, if the signing key isn't a valid P-256 point, or if the slot is
  disabled and the new link key has the fingerprint of the one it was disabled with (a disabled
  slot comes back only with new keys).
- `SLOT_DISABLE` wipes the slot's keys, keeps the link key's fingerprint, counter +1. Over Wi-Fi
  it is refused if it would leave **no slot in use** (the node would be unreachable but by
  USB). Disabling an empty slot is refused.
- Changing the link's own slot doesn't change the open link (its session keys are made); the
  node closes the link right after `SLOT_RESULT` when its own slot was disabled or got a new
  link key, so it reconnects with the new state.
- Every change is printed on the console and sent as a `LOG`: slot, new state, counter, by whom,
  fingerprints; never a key.

`SLOT_RESULT` statuses: `0` done, `1` malformed (length, slot over 7), `2` refused: same key
as when disabled, `3` refused: would leave no slot in use, `4` refused: invalid signing key or
all-zero link key, `5` refused: the slot to disable isn't in use, `6` couldn't store (flash),
`7` couldn't check the signing key (out of memory; try again).

### 20.5 Updates signed by a slot

`UPDATE_BEGIN` (§9.1) may be **105 bytes**: the 104 before (with the flags byte, 0 if not going
back), then the **slot** (u8) whose signing key made the signature. A 103- or 104-byte request
means slot 0. The node answers `UPDATE_READY` status 5 if that slot isn't in use (or, with no
slot in use, the built-in key doesn't verify). The signed message is unchanged.

### 20.6 Test vectors

`protocol/slot-vectors.txt` is read by the firmware host tests (mbedtls) and the service's Rust
tests; both must pass from the same file. One item per line, fields separated by spaces, blank
lines and lines starting with `#` ignored. Hex is lower case; a serial is its 16 ASCII
characters; addresses are `a.b.c.d`; ports, timestamps and slots are decimal.

- `v3keys <link key> <node nonce> <service nonce> <shared> <node public> <service public> <slot> <n2s> <s2n>`:
  the session keys of 20.2 for these inputs (32, 16, 16, 32, 32, 32 bytes, slot 0-7), 32 bytes
  each. The inputs are 8.1's (RFC 7748's keys), with slots 3 and 0.
- `beacon2 <serial> <link key> <slot> <a.b.c.d> <port> <timestamp> <nonce> <beacon>`: a 40-byte
  version 2 beacon (20.3) a node holding that link key in that slot accepts, with exactly these
  fields (nonce 8 bytes); the service's encoder makes exactly these bytes.
- `reject2 <serial> <link key> <slot> <beacon>`: a datagram a node holding that link key in that
  slot refuses: a changed tag byte, a changed slot byte (tag left), version byte 1 on 40 bytes,
  39 bytes, and a correctly tagged beacon naming slot 8.

## 21. Sharing between servers

Servers of a cluster keep one shared table of items (docs/clustering.md, "Sharing: how it
works"; `service/cluster/src/share.rs`). These messages go only between servers, and from a server to a
client, over the encrypted links between them; a node never sends or receives them.

Every share message has the same payload: the sender's **sharing version** (u8, now 1), a
**flags** byte (bit 0: more parts of this message follow; other bits 0) and a part of the
**body**. A body longer than one frame (2046 bytes a part) is sent as several parts of the same
kind, in order, all but the last with bit 0 set; the receiver joins them. Parts of two messages
are never interleaved on one link (a part of another kind before the last part is an error and
both are dropped). A body over 4 MiB joined is refused.

| Kind | Name | Body |
|---|---|---|
| `0xA0` | `SHARE_DIGEST` | 32 bytes: SHA-256 over every item's key and stamp, in key order |
| `0xA1` | `SHARE_INDEX` | JSON: `[[key, stamp], ...]` for every item |
| `0xA2` | `SHARE_FETCH` | JSON: `[key, ...]`, the items wanted |
| `0xA3` | `SHARE_CHANGES` | JSON: `[{"key", "value", "stamp"}, ...]`; `value` null for a deleted marker |

A stamp is `{"ms": u64, "counter": u32, "server": id}`; stamps compare by `ms`, then `counter`,
then `server` (bytewise). A null field of a settings document is no item at all: it would read as
deleted. The digest hashes, per item in key order: the key's length (u64 LE)
and bytes, the server id's length (u64 LE) and bytes, `ms` (u64 LE) and `counter` (u32 LE).

- **On linking up**, and every 60 s, each side sends `SHARE_DIGEST`. A side whose digest differs
  answers with `SHARE_INDEX`; a side receiving an index answers with `SHARE_FETCH` for the keys
  whose stamp there is higher or that it lacks (none: no answer); `SHARE_FETCH` is answered with
  `SHARE_CHANGES` holding those items.
- **A change made on a server** is sent at once to every linked server and client as
  `SHARE_CHANGES`. A server that takes a change it didn't have (a higher stamp) sends it on once
  to its other links; an equal or lower stamp is dropped.
- **Clients** are sent no secret items but the pairings (`secret/bonds/`) and the shared Bluetooth
  identity (`secret/shared_identity`, `secret/identity`): others are left out of `SHARE_CHANGES`,
  `SHARE_INDEX` and the answer to `SHARE_FETCH`, and the `SHARE_DIGEST` between a server and a client
  covers only what a client may read. From a client a server takes only its own member item, a key slot
  it may claim, nodes and pairings (docs/clustering.md, Clients).
- **Rules a stamp can't override:** an item `slots/<n>` whose value has `"state": "disabled"`
  is only replaced by one with a different `signing_fingerprint`; an item `members/<id>` whose value
  has `"removed": true` only by one with a different `join`.
- **Keys:** the settings file's fields under `settings/` (one item per field, path parts
  joined by `/`, a `/` in a part written `~1` and a `~` as `~0`), settings that can differ per
  server under `per_server/default/<field>` (the cluster default) and `per_server/<server id>/<field>`
  (that server's own value), `slots/<n>`, `members/<id>`, `approved/<address>` (`{"can": bits}`: 1 types,
  2 points; `{}` until the device is first seen) and `approved/since`,
  and secret items (pairings, the shared Bluetooth address and its keys) under `secret/`, which
  are stored apart and never logged. The identity is `secret/shared_identity`, set by the first
  server that has one and never replaced by a server's own; `secret/identity` is where versions up
  to 0.5.0 have it, each writing its own (docs/clustering.md). Items a server doesn't understand are kept and passed on
  as they are.

### 21.5 Cluster requests: `CLUSTER`

| Type | Name | Payload |
|---|---|---|
| `0xA4` | `CLUSTER` | version u8 (1), flags u8 (bit 0: more parts follow), then that part of a JSON object with `t` saying which request |

Sent on either connection of a pair once synced; the answer, if any, goes back on the same
connection. A message longer than one frame is sent as parts, in order, the last with bit 0
clear; the receiver joins them per connection (at most 1 MiB). **May hold keys, join codes and
Wi-Fi passwords: never logged.**

| `t` | From → to | Fields | Answer |
|---|---|---|---|
| `check` | a node's holder → the server on a slot | `node`, `slot`, and the node's `state`, `link_fingerprint`, `signing_fingerprint` for it (hex) | `fill` if the node lacks the slot's keys |
| `fill` | that server → the holder | `node`, `slot`, `link_key` (hex, 32 bytes), `signing` (hex, 65 bytes) | none; the holder sends `SLOT_SET` to the node and forgets the keys. Refused unless the sender's member item has that slot and `slots/<slot>` has that signing key |
| `code_for` | the server that added a new one → the new one | `for`: the member to introduce | `code` (`for`, `code`, `port`: its listener) or `busy` (a code is open: ask again) |
| `introduce` | that server → each other member | `id`, `name`, `address` (ip:port), `code` | none; the member joins the new server as from the window (§19.1) |
| `rotate` | any member → a member | — | none; the member makes new keys |
| `status` | each server → every connected member: when it changes (at most every 2 s), when a link comes up, and every 30 s, to a member whose own status has `keeps_status: true` (since 0.9.1); every 2 s to any other (0.8.0 and 0.9.0 forget a server 6 s after its last status) | `nodes`, `devices`: the server's own connected nodes and the devices connected through them, as in its `GET /api/v1/state`; `keeps_status` | none; since 0.9.1 the others show them with "held by" for as long as the link is up (a link that hears nothing for 5 s is taken down), before that for 6 s after the last one |
| `http` | a server → the server holding a node | `n` (number), `method`, `path`, `body` (text): a window request about that node, or a device connected through it | `http_answer` (`n`, `status`, `body`) within 15 s. Run as if asked in the holder's window, and never passed on again |

The shared items it relies on (§21.4 keys): `members/<id>` = `{name, slot, since, join,
removed}`, and `slots/<n>` = `{state: "in_use", signing, signing_fingerprint}` or
`{state: "disabled", signing_fingerprint}` (hex). A server claims a slot with its own signing
key; when two claim one slot, the member with the lower `since` (then id) keeps it and the other
moves to a free slot. After each `SLOTS` from a node, its holder fills the slots in use in the
cluster that the node lacks (its own slot itself, others by `check`) and disables on the node
the slots disabled in the cluster. It sends `SLOTS_GET` to the nodes it holds when the slot table
changes, and every 10 s while one lacks something.

**New keys and the node's way back.** A server that makes new keys can't know whether a node has
them until the node says so in `SLOTS`, or links with them. Until then it keeps the link keys from
before with their slots: it doesn't disable or refill those slots on the node, sends beacons
(§20.3) for each, and answers a hello with one of the keys, chosen by the first byte of the node's
nonce. A node that isn't in the slot named closes the connection and tries again with a new nonce.

## 22. Input in batches, by UDP (firmware 0.14.0)

TCP (§8) hands over nothing that follows a lost segment until that segment has been sent again, and
lwIP's timer for that runs in steps of 500 ms. On a busy 2.4 GHz network one lost packet can hold up
every report behind it. So on Wi-Fi, input reports can take a road of their own. Everything else
stays on the link, and USB, serial and software nodes are as before.

**The offer.** After a `HELLO` with firmware 0.14.0 or later over link version 3, the service sends
**`INPUT_OFFER`** (0x15): port u16, the UDP port it takes input on (the number of its TCP port), or 0
if it has none. A node without it, or offered nothing, sends `INPUT_REPORT`s as ever. An offer over
USB is ignored.

**Numbers.** From the offer on, the node numbers its input reports: u32, from 2, one more for each,
wrapping. Number 1 is no report but the marker that starts numbering.

**A batch** holds reports, oldest first. Integers are little-endian:

```text
0   4  last        the last number the node has given out
then for each report:
0   2  behind      how far its number is behind `last`
2   1  dev
3   1  generation  as in the DEV_CONNECTED of the device it's from
4   4  timestamp   when it arrived over Bluetooth, on the node's clock (§2.2)
8   2  length      at least 1
10  n  report      as in INPUT_REPORT
```

- Numbers only go up in a batch. A number at or below `last` that the service hasn't had, and that
  the batch leaves out, is a report the node let go of: it won't come.
- The service takes each report once, by number, in order, as the `INPUT_REPORT` it stands for.
- **Generation.** A batch by UDP can overtake the `DEV_CONNECTED` of a device in it. The service
  leaves a report whose generation is ahead of the one it knows, and all after it, for a later batch
  (1 s at most), and drops one whose generation is behind: that device has gone. So a report never
  reaches another device that has since got the same `dev`.

**Two roads.** The same batch goes either way:

- **`INPUT_BATCH`** (0x16): as a frame on the link. Each report goes once. The first batch after an
  offer always goes this way, even with no reports in it, as the marker.
- **A datagram.** It holds **every report the service hasn't confirmed**, so the next one makes good
  whatever was lost. If no report comes, the same ones go again after 20 ms, then 40, then every 80.

| Offset | Bytes | Field |
|---|---|---|
| 0 | 8 | the session's id |
| 8 | 8 | the sender's datagram count, u64, from 0, never repeated |
| 16 | n | the plaintext, sealed with ChaCha20-Poly1305 |
| 16+n | 16 | the tag |

The nonce is the count (u64 LE) and four zero bytes; bytes 0–15 are the associated data. The plaintext
is a batch from the node, and from the service a **confirmation**: u32, the number up to which it has
taken every report or knows it isn't coming. (A longer plaintext from the service is a message for a
console's node: §23.1.) The keys are made from the link's two session keys (§20.2),
so they are new for every connection and never shared with the link's records:

- node to service: HMAC-SHA256(n2s key, `blueteeth v3 input n2s`)
- service to node: HMAC-SHA256(s2n key, `blueteeth v3 input s2n`)
- id: the first 8 bytes of HMAC-SHA256(n2s key, `blueteeth v3 input id`)

Either side drops, without a word, a datagram with an id it doesn't know, one that doesn't open, and
one whose count isn't above the last it opened (an older one holds nothing a newer one doesn't). The
service also wants it from the address at the other end of the link. A datagram never closes the link.
The service confirms a batch at once if its last confirmation is 10 ms old, else when it is.

**Which road.** The node starts on the link and sends an empty batch by UDP (`last` is what has been
confirmed, so it lets go of nothing), three times 100 ms apart. When a confirmation comes back it
keeps what it sends on the link until that is confirmed, and once everything sent before then is, it
moves to UDP. If nothing is confirmed for 1.5 s while something is owed, it goes back to the link
with every report that wasn't, and tries UDP again after 2 s, then 4, 8, 16, 32 and every 60. Numbers
make it safe: a report that comes both ways counts once. (Firmware 0.14.0 went back after 250 ms and
waited 5 s at first. A weak network is often quiet for that long, and TCP, whose waits double with
each loss, then held input up for seconds.)

**When the network can't keep up.** From firmware 0.14.1, with 6 datagrams or 1300 bytes of reports
on their way and not confirmed, new reports wait for a confirmation or the next sending again (20 ms,
then 40, then 80). Each datagram holds all that is owed, so sending one for every report would fill a
slow radio with ever larger datagrams and never catch up.

**Still there.** A confirmation counts as word from the service for the 5 s after which a silent link
is closed (§8; from firmware 0.14.1), as a datagram does for the service.

**When Wi-Fi stalls.** The node keeps at most 1300 bytes of reports, so all of them fit in one
datagram. When there's no room, the oldest report that a later one replaces gives way: from the same
controller, with the same report ID and length. Mouse movements, keys, a Switch controller's answers
to commands (0x21, and 0x06 on Switch 2) and anything from a Steam controller aren't replaced; the
oldest goes only if nothing else can. On the link a batch waits while 16 segments or more are
unacknowledged, rather than join the end of that queue.

**Priority.** Both ends mark the link and the datagrams DSCP EF (IP TOS 0xB8), which Wi-Fi puts in its
voice queue (RFC 8325). It helps where the mark is looked at: an access point sending to the node or
the PC, and an ESP32 node. The CYW43439's driver sends everything at normal priority, and Windows
leaves the mark off.

**The antenna.** A Pico node scans for Bluetooth devices all the time, on the antenna it also has Wi-Fi
on. While a device on it is connected over Wi-Fi it scans 30 ms of every 100, as an ESP32 always does.
From firmware 0.14.6, while input flows (10 reports a second or more, and 5 s after) both scan only
20 ms of every second, unless a device is being looked for or paired (`docs/wifi-latency.md` §5). From
firmware 0.19.0 a console's node does so too while anybody plays there, whichever node their controller is on.

Vectors: `protocol/input-vectors.txt`, checked by the service's and the firmware's tests.

## 23. Playing on a game console (firmware 0.17.0)

A node whose USB port is a console's (§13 key `0x12`) shows the console up to four controllers
(key `0x13`; four wired Pro Controllers before firmware 0.20.0),
and has only Wi-Fi to reach the service (`docs/console-usb-plan.md` §3.1). The service says what each
controller holds; the four are its slots, 0 to 3.

Its status light (key `0x02`) shows whether it has its server, from firmware 0.17.1: one flash every 2 s while
it joins Wi-Fi, two while it looks for its server, then solid; solid but out briefly every 2 s: the console isn't
using it. Quiet: the flashes are short and every 4 s. The fast blink is as on other nodes. A fitted light (key `0x0F`),
from 0.17.3: purple if it has colours; climbs from out to bright every 2 s while it joins Wi-Fi, every 0.6 s while it
looks for its server, then steady, or a faint glow with a short flash every 2 s while the console isn't using it.

### 23.1 `CONSOLE_INPUT`

Service → node: what every slot holds now, and the button changes not yet confirmed.

```text
0   4  number      from 1, one more for each new state, wrapping, never 0
4   1  used        bit per slot, bit 0 slot 0; other bits are refused
then for each used slot, in ascending order:
0   1  length      at least 11, 23 with motion, 25 with triggers, 30 with a mouse; what else follows is skipped, so fields can be added
1   3  buttons     u24, the button bits of firmware/src/pro_pad.h
4   2  left x      u16, 12 bits, centre 0x800; up and right the larger
6   2  left y
8   2  right x
10  2  right y
12  6  accel       X, Y, Z, i16; 1 g is 4096 (only if length is at least 23, from firmware 0.19.0)
18  6  gyro        X, Y, Z, i16; 1 °/s is 13371 / 936
24  2  triggers    how far the left and right are pulled, u8 (only if length is at least 25, from 0.20.0)
26  5  mouse       how far a mouse has gone in all: X (right) and Y (down) u16, wheel (away) u8, all wrapping
                   (only if length is at least 30, from 0.23.0)
then, until the end, each button change not yet confirmed, oldest first:
0   2  behind      how far the number of the state that made it is behind `number`
2   1  slot
3   3  buttons     u24, the slot's buttons from that change on
```

A payload that isn't laid out like this is refused as a whole (on the link: `ERROR` 2), as is one
sent to a node whose USB port is a computer's.

**At the node:**

- Each button change is shown to the console for one USB report at least, in turn, so a press and its
  release that arrive together are both seen. At most 16 wait per slot; the oldest go first.
- Of the sticks and the motion only the latest counts.
- The mouse, one for all slots, is only there with Xbox 360 controllers (kind 1). It moves by what a slot's totals grew
  since the last message; the first after a slot is taken only says where they start. Button bits 4 and 5 are its left
  and right button. Such a node has one more USB interface than controllers.
- Motion is a Pro Controller's: X to its top, Y to its left, Z up. A slot without it lies flat and still. When a
  slot's motion hasn't changed for 100 ms its gyro is taken as zero, so a turn doesn't go on through a gap.
- A number at or below the last one taken (across the wrap) is only a sign of life.
- With nothing from the service for 500 ms, every slot lets go of everything.
- A slot that is no longer used lets go at once.
- `SYNC` starts over: nothing is held, and the numbers start again.
- A controller past the number key `0x13` gives isn't shown. Kinds other than the Pro Controller have the face buttons
  by their place (B is the bottom one), and the triggers as far as they are pulled; without `triggers`, ZL and ZR pull
  them all the way.

**The service** sends it when something changes (packets at least 4 ms apart), sends changes that
aren't confirmed again after 15 ms, backing off to 100 ms, and sends the state every 100 ms while a
slot is used. A change older than 500 ms is dropped, and a packet holds at most 16.

**By UDP.** It travels on the road of §22: a datagram from the service to the node, with the
service-to-node key, the id, and the same datagram count as the confirmations (one count for both).
A plaintext of exactly 4 bytes is a confirmation; any other starts with the message type, `0xB0`,
followed by its payload. Until the service knows the node's UDP address, and whenever nothing has
been confirmed for 150 ms, it goes as a frame on the link too (then every 50 ms at most). Both roads are safe because of the
numbers.

### 23.2 `CONSOLE_INPUT_ACK`

Node → service, on the link.

```text
0  4  number     the last state taken
4  4  shown      the newest state the console has taken in a USB report; 0 none
8  4  shown_at   when it did, µs on the node's clock (§2.2)
```

Sent at most every 10 ms when a packet carried button changes, else every 50 ms when something
advanced.

### 23.3 `CONSOLE_STATUS`

Node → service, after `SYNC` and when it changes.

```text
0  1  flags   bit 0: a console or computer has taken the controllers; bit 1: asleep (suspended)
1  1  asked   the controllers the console has asked for input, bit 0 the first
```

### 23.4 `CONSOLE_OUTPUT`

Node → service, on the link, from firmware 0.18.0: what the console asks of every controller now.

```text
0   1  length   of each slot below, at least 9; what follows the 9 bytes is skipped
then for each of the four slots:
0   8  rumble   the left actuator, then the right one, 4 bytes each
8   1  lights   the player lights as subcommand 0x30 sets them: bits 0-3 on, bits 4-7 flashing
9   2  motors   the strong and the weak motor, u8 (from firmware 0.20.0): from kinds other than the Pro
                Controller, whose rumble is still
```

Sent when it changes (at most every 20 ms), every 50 ms while anything rumbles, and after `SYNC`.

**Rumble** isn't what the console sent. The console packs steps that build on each other
(`docs/research/controllers-nintendo.md` §2.7), so the node follows them all and sends the strongest each band was
since the last message, in the one form that stands on its own. A message can be late or missing without harm. The
node takes it as over when the console says nothing for 500 ms.

**The service** gives it to the device in that slot: as it is to a Nintendo controller, as two motor speeds and a
player number to any other. It stops the rumble by itself after 500 ms without a message, when the link ends, and
when the device leaves the slot. The player number is the console's, and changes nothing in the service's own.

## 24. Waking a Switch 2 (firmware 0.22.0)

A sleeping Switch 2 listens for the advertisement its own controllers send when a button is pressed, and wakes for one
that carries its address and comes from a controller it knows. Nothing in it is secret. The layout is from
[alexvnesta/switch2controller](https://github.com/alexvnesta/switch2controller) and
[ndeadly/switch2_controller_research](https://github.com/ndeadly/switch2_controller_research); not tried by this
project yet. The first Switch isn't known to wake for anything like it.

```text
0  6  controller  the address to send as, as text order (first byte first)
6  2  product     u16, its USB product: 0x2066 Joy-Con 2 (R), 0x2067 (L), 0x2069 Pro Controller 2
8  6  console     the Switch's address
```

- `SWITCH2_WAKE`, service → node: send it for 3 s. The node advertises under the controller's address as a random one,
  in a form nothing can connect to. Its own address and connections stay; its scan may stop for some milliseconds.
- `SWITCH2_WAKE_DONE`, node → service: status u8: 0 sent, 1 Bluetooth is off, 2 busy (connecting, or already sending),
  3 the radio refused.
- `SWITCH2_HEARD`, node → service: the layout above and rssi i8, at most once a second, when a Switch 2 controller
  advertises for a console that isn't this node. The service offers it for a minute and keeps it only when told to.

## 25. Sound (firmware 0.24.0)

A node that sets bit 2 of `NODE_BOARD`'s features plays sound on Bluetooth headphones and speakers (A2DP, SBC). The
service encodes; the node only passes packets on.

**Which devices.** `PAIR` with flag `0x01` pairs a Classic device as one that plays sound. The service sets it for what
says so in its class of device, and only to a node that can. Once paired, the device's own class tells the node, so it
connects again through any node that has its bond and can play sound.

**As a device.** It is announced with `DEV_CONNECTED` like any other, so names, signal, rooms and where it plays work
as for the rest. Its report descriptor is made up by the node: a collection of page `0xFFBA`, usage `0x01`, which says
it is a sound device (the kind `audio`, §14), then a Consumer Control collection for its buttons. Their
`INPUT_REPORT` is one byte: bit 0 play/pause, 1 next, 2 previous, 3 stop, 4 volume up, 5 volume down. The node says a
button was let go at once, as many devices never do. A device of this kind is never handed off (§14) and never dropped for a weak link: each move is a gap of seconds, and many don't come back alone.

**`AUDIO_FORMAT`** (`0xC0`, node → service): it is ready for sound, in this format. After its `DEV_CONNECTED`, again
after every `SYNC`, and when the format changes.

```text
0   1  dev
1   1  codec         0 SBC; the service ignores others
2   2  rate          samples a second: 44100 or 48000
4   1  channels      0 mono, 1 dual, 2 stereo, 3 joint stereo
5   1  blocks        4, 8, 12 or 16
6   1  subbands      4 or 8
7   1  allocation    0 loudness, 1 SNR
8   1  bitpool_min
9   1  bitpool_max   the most the device takes
10  2  max_payload   bytes of SBC frames that fit in one Bluetooth packet
12  1  volume        0 to 127; 0xFF: it hasn't said
```

**`AUDIO_PLAY`** (`0xC1`, service → node): dev u8, playing u8, keep u16. Playing 1: start, and hold sound back until
`keep` ms of it wait, and again whenever it ran out; the same again only changes `keep`. Playing 0: stop, and drop what
waits.

**`AUDIO_DATA`** (`0xC2`, service → node): dev u8, number u16, frames u8 (1 to 15), then that many SBC frames of equal
length. One Bluetooth packet. `number` goes up by one each time. The node sends them at the pace of the format's rate,
in order; one that comes after its turn is dropped. It never answers, and there is no sending again.

**`AUDIO_VOLUME`** (`0xC3`, either way): dev u8, volume u8 (0 to 127). To the node: set it on the device. To the
service: it was changed on the device.

**`AUDIO_STATUS`** (`0xC4`, node → service): once a second while playing, and when the state changes.

```text
0  1  dev
1  1  state    0 stopped, 1 filling, 2 playing
2  2  waiting  ms of sound it holds
4  2  missing  packets that never came
6  2  late     packets that came too late, or found no room
8  2  empty    times it ran out
```

**`AUDIO_CALL`** (`0xC5`, service → node, firmware 0.27.0): addr[6]. Headphones and speakers don't look for a node once
they are dropped, so the node chosen for them calls them, for up to 5 seconds. Only if they are paired here, no other
plays here and no pairing runs. There is no answer: `DEV_CONNECTED` follows if they came. The radio does little else
during a call, so the service calls at most 4 times, 12 seconds apart.

**`AUDIO_WATCH`** (`0xCB`, service → node, firmware 0.29.0): count u8 (0 to 8), then for each: addr[6], name_len u8 (0 to
29), name. The headphones and speakers to listen for, instead of those before; kept until a restart. Many say over
Bluetooth LE that they are on. The LE address often is a random one that changes, so an advert or scan response is
theirs if it comes from their own address as a public one, or has their name: whole, or its first 8 or more characters if
marked as shortened. Upper and lower case count as the same, and `LE_` before the name or ` BLE`, ` LE` after it is left
out (with `_`, `-` or a space between). Others of the same name can't be told apart. A list that is cut short or too long
is answered `ERROR` 2 and changes nothing.

**`AUDIO_HEARD`** (`0xCC`, node → service): addr[6] as in `AUDIO_WATCH`, rssi i8 (dBm), taken u8 (1: others play on this
node). At most once a second for each, and not while they are connected to this node. The service calls them
(`AUDIO_CALL`) once they're heard after 20 s of silence, at most 3 times, and after calls in vain only after 5 minutes of
it: they say they're on also while they play for a phone.

**`AUDIO_MIC`** (`0xC6`, either way, firmware 0.28.0; feature bit 5): dev u8, state u8, reason u8. The microphone of
headphones, over a Hands-Free voice link beside the sound (mSBC, 16 kHz, one channel; no other kind). To the node:
state 1 opens it, 0 closes it, reason 0. To the service, whenever it changes:

```text
state   0 closed, 1 opening, 2 open, 3 refused
reason  of 3: 1 the radio's patch doesn't fit, 2 the headphones don't open one, 3 only the older kind (CVSD),
        4 it ended by itself or went silent
```

Headphones play one or the other, so `AUDIO_DATA` is dropped from state 1 on, until it's closed or refused. Packets of
sound are numbered anew then. The node tries 3 times, and a `SYNC` closes it. The radio of a Pico 2 needs a patch for
voice links, loaded when one is first asked for. The radio may still crash, which takes every connection with it: the
node notices within a second, says so in a `LOG` and restarts.

**`AUDIO_VOICE`** (`0xC7`, either way, while it's open): dev u8, number u16, damaged u8 (1: on the air), 60 bytes: 7.5 ms
as the voice link carries it (`0x01`, a sequence byte, 57 bytes of mSBC, a byte of nothing). To the node, its first two
bytes are ignored: the node sets them. To the service, a frame may begin anywhere, as some radios cut them up. The node
plays silence when it has none, and keeps 3 waiting (22 ms).

The counts go up from the connection's start and wrap round. Input goes first at both ends: a server that has more
than a few `AUDIO_DATA` waiting for a node drops the oldest.

## 26. A TV box's remote (firmware 0.25.0)

A node that sets bit 3 of `NODE_BOARD`'s features can be one Bluetooth LE device to a TV box (Google TV, Android TV):
a keyboard, media keys, a mouse and a game controller in one (HID over GATT). It stays a normal node meanwhile: its
controllers connect as before. A node serves one box.

**Its address** there is a random one (static, Core 5.3, Vol 6, Part B, 1.3.2.1) that the node makes when it pairs and
drops when it forgets the box. It isn't the shared identity (§15), so several nodes can each have a box of their own.
The bond with the box stays on the node: it is never synced (§12), and a box that advertises is never taken for a
controller.

**`TV_SET`** (`0xC8`, service → node):

```text
0  1  action   1 pair: forget the box it has, and let a new one pair; 2 stop pairing; 3 forget the box
then only for 1:
1  2  seconds  how long a box may pair, 10 to 600
3  n  name     what the box lists the node as: UTF-8, 1 to 20 bytes
```

Only while it pairs does the node accept a new box. Anything else that connects is turned away.

**`TV_INPUT`** (`0xC9`, service → node): one report: its id u8, then exactly its bytes, little-endian.

| Id | Is | Bytes |
| --- | --- | --- |
| 1 | keyboard | modifiers, 0, six keys (page 7), as a boot keyboard |
| 2 | media keys | two usages u16 (page 0x0C), 0 for none |
| 3 | mouse | buttons (bit 0 left, 1 right, 2 middle, 3 back, 4 forward), x i16, y i16, wheel i8 |
| 4 | game controller | buttons u16, hat (0 up, clockwise to 7; 8 none), left x, left y, right x, right y u16 (centre 0x8000, down the larger), left and right trigger u8 |

The controller's buttons, from bit 0: A, B, C, X, Y, Z, L1, R1, L2, R2, Select, Start, Home, L3, R3 (Linux's order, so
Android needs no key layout of its own).

Every report but the mouse's movement says all that is held. The node drops one that changes nothing, keeps up to 24
that wait for the radio, and joins movements (and stick positions between the same buttons) into one. **Nothing sticks:**
while anything is held the service sends it again every 300 ms, and the node lets go of everything after 1 s without a
`TV_INPUT`, and at `SYNC`. What is pressed while the box is away waits for up to 3 s.

**`TV_STATUS`** (`0xCA`, node → service), after `SYNC` and when it changes:

```text
0  1  state  0 no box; 1 pairing; 2 has a box, which isn't connected; 3 connected, not ready; 4 ready
1  1  leds   what the box lights on a keyboard (bit 0 Num Lock, 1 Caps Lock, 2 Scroll Lock)
```

## 27. A Bluetooth controller (firmware 0.26.0)

A node that sets bit 4 of `NODE_BOARD`'s features can be **one** Bluetooth Classic HID device to one receiver: a game
console, or anything else that takes such a device. Setting `0x12` (§13) set to 2 makes it one from its next start. It
is nothing else then: it looks for no device, and refuses `SCAN_START`, `PAIR`, `PAIR_INPUT`, `CONNECT`, `SWITCH2_WAKE`,
`TV_*` and `AUDIO_PLAY` (`ERROR`, report refused). Its USB port stays a computer's.

**Its address** is the radio's own with the locally administered bit, not the shared identity (§15). The receiver's key
stays on the node: it is never synced (§12).

**`PAD_IDENTITY`** (`0xB9`, service → node), after `SYNC`, before anything else of this section: what it is to the receiver.
The radio is off until then.

```text
0   1  kind        0 a Nintendo Switch Pro Controller, made from CONSOLE_INPUT (§23.1), slot 0 only;
                   1 the device that follows, passed on as it is
then only for 1:
1   3  class       class of device
4   1  id_source   1 Bluetooth SIG, 2 USB-IF
5   2  vendor_id
7   2  product_id
9   2  version
11  1  n           the name's length, 1 to 32
12  n  name        UTF-8
..  1  m           the neutral report's length, 0 to 128 (0: not known)
..  m  neutral     the input report that says nothing is held, its ID first
..  .. descriptor  the report descriptor, 1 to 1024 bytes
```

Another identity than before (`neutral` doesn't count) restarts Bluetooth, and the node forgets its receiver.

**`PAD_SET`** (`0xB8`, service → node):

```text
0  1  action   1 pair: forget the receiver it has, and let a new one pair; 2 stop pairing; 3 forget the receiver;
               4 somebody plays: call the receiver for 10 s if it isn't connected;
               5 disconnect from the receiver and keep it, as who plays there has another way (firmware 0.27.0)
then only for 1:
1  2  seconds  how long a receiver may pair, 10 to 600
```

It can be found only while it pairs. Otherwise only its receiver may connect.

**`PAD_STATUS`** (`0xBA`, node → service), after `SYNC` and when it changes: state u8: 0 it hasn't been told what it is;
1 no receiver; 2 pairing; 3 has a receiver, which isn't connected; 4 connected.

**Converted**, §23's messages say the rest: `CONSOLE_STATUS` (attached: the receiver is connected), `CONSOLE_OUTPUT`,
`CONSOLE_INPUT` and its `ACK`.

**As it is:**

- **`PAD_REPORT`** (`0xBB`): type u8, then the report, its ID first if it has one, at most 560 bytes. Service → node:
  1 input. Node → service: 2 output, 3 feature. Up to 8 input reports wait for the radio; then the oldest goes.
- **`PAD_ASK`** (`0xBC`, node → service): the receiver wants a report: type u8 (1 to 3), ID u8. The service answers with a
  `PAD_REPORT` of that type with bit 4 set, or an empty one if there is no such report. Without an answer in 1.5 s the
  receiver is told "not ready".

**Nothing sticks:** the service sends the neutral report when the device goes. If nothing at all comes from the service for
1 s (it pings, §4.3), the node sends it itself.
