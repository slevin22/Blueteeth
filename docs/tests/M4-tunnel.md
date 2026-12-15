# M4 step 3 test: devices over the tunnel

**What this proves (plan §7, M4):** a node passes its Bluetooth devices to the PC over
USB with the tunnel protocol (`../../protocol/tunnel.md`): each device is announced
with its report descriptor, its input reports arrive intact and in order, and a device
going away is reported.

**Needs:** node A running `roamba_m4` (step 3 or later) on USB, and the devices it
already has bonds for from M1 and M3a:

| Device | Transport | Expect |
|---|---|---|
| Xbox Wireless Controller #1 (`3C:FA:06:00:00:C2`) | BLE | no report IDs in the LE sense: the node strips BTstack's added ID if the descriptor declares none |
| Logitech MX Master 3 | BLE | report IDs: every report starts with one |
| Epomaker TH80 (`B4:EE:25:00:00:2A`) | Classic | report IDs likely; the Bluetooth `A1` header must be gone |

**Time:** about 5 minutes. Claude runs the commands; the owner uses the devices.

---

## Already checked without devices (2026-12-15)

`tunnel-check` against node A, twice (the second run reopens a tunnel the node already
considers active):

- The `PING` fence works: 0 old frames, 0 junk bytes.
- `HELLO`: protocol 1, firmware 0.4.0, up to 6 devices, payloads up to 2048.
- An output report to a missing device gets `ERROR 3`; an unknown type gets `ERROR 1`.
- 1000 `PING` round trips: median 159–160 µs, p99 384–588 µs, max about 1.9 ms.
- No frames lost.

## Steps

1. Claude runs, from `service/`:

   ```powershell
   & "$env:USERPROFILE\.cache\roamba\service-target\debug\tunnel-check.exe" --watch 70
   ```

   (70 s: 30 s for the first device and 20 s for each of the other two.)
2. Within the first few seconds, the owner switches on the three devices (controller:
   Xbox button; mouse: wake it on its node A channel; keyboard: any key).
3. Each device should print a `dev N: connected` line with its address and descriptor
   size. Then use each one: move the sticks and press buttons, move the mouse, type.
   Every 5 s the check prints each device's report rate and last report.
4. Before the window ends, switch one device off (or let it sleep). A
   `dev N: disconnected` line should follow.

## Pass

- Each device is announced once, with the right transport and address and a descriptor
  of plausible size (a few hundred bytes).
- Report rates while in use look like M3a's (controller ~ 90–125/s while moving).
- Last reports look right: keyboard reports start with a report ID, not `a1`; the
  controller's report is its usual length, with no stray leading byte.
- `frames lost after the fence: 0` and `junk bytes: 0`.
- The disconnect is reported.

## Known gaps (later steps)

- Names are empty and vendor/product IDs unknown (`source Unknown`): reading them
  (LE Device Information, Classic SDP Device ID) comes later.
- LE devices with more than one HID service: only the first is passed on.
- Output reports (keyboard LEDs, rumble) are wired up but only checked once the service
  presents devices to Windows (step 4).

## Results

**2026-12-15, node A, 70 s watch: PASS.**

| dev | Device | Announced as | Descriptor | Reports |
|---|---|---|---|---|
| 0 | TH80 keyboard | classic `B4:EE:25:00:00:2A` | 221 bytes | 9 bytes, ID `01` first, no `a1` header (e.g. `0100001c…` = Y key) |
| 1 | MX Master 3 | LE `DB:60:E3:00:00:10`, random address | 97 bytes | ID `02` first (mouse report) |
| 2 | Xbox controller #1 | LE `3C:FA:06:00:00:C2`, public address | 283 bytes | ID `01` first, then sticks and buttons |

- All three descriptors declare report IDs, so every report keeps its ID; the
  no-ID path (stripping BTstack's added LE ID) wasn't exercised.
- The owner switched the mouse off (step 4). It disconnected twice (reason `0x13`,
  the device ended the link) and reconnected once in between. Each disconnect was reported, and the reconnect
  was announced again, reusing `dev 1`.
- Frames lost after the fence: 0. Junk bytes: 0. `PING` median 162 µs, p99 535 µs.
- The printed rates are 5-second averages including idle time (peaks: mouse 51/s,
  controller 36/s), so they can't be compared with M3a's in-use rates. Since no frame
  was lost, the tunnel forwarded every report the node received. Per-report latency
  through the tunnel is M3b's job.
