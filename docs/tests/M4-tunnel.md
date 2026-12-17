# M4 step 3 test: devices over the tunnel

**What this proves (plan §7, M4):** a node passes its Bluetooth devices to the PC over
USB with the tunnel protocol (`../../protocol/tunnel.md`): each device is announced
with its report descriptor, its input reports arrive intact and in order, and a device
going away is reported.

**Needs:** node A running `blueteeth_m4` (step 3 or later) on USB, and the devices it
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
   & "$env:USERPROFILE\.cache\blueteeth\service-target\debug\tunnel-check.exe" --watch 70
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

- Names and IDs (added after M4, 2026-12-15): LE devices give theirs from the Device
  Information Service (PnP ID) and the GAP Device Name (long read when it fills one
  packet); Classic devices from their SDP Device ID record and a remote name request.
  The node announces a Classic device once its descriptor, ID query and name are in
  (the name waits at most 3 s). Checked on node A: Xbox "Xbox Wireless Controller"
  045E:0B13, MX Master "MX Master 3S" 046D:B034 (now presented with Logitech's IDs,
  Windows OK), TH80 "BT3.0 KB" with no Device ID record (keeps the test IDs).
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

---

# M4 step 5 test: end to end in Windows, and M3b latency

**What this proves (plan §7, M4 and M3b):** Bluetooth devices on a node work in Windows
as if plugged in: input reaches applications, output reports (keyboard LEDs) reach the
device, devices and the node can come and go. And it measures the report latency from
Bluetooth to the USB/IP client.

**Setup:** node A running `blueteeth_m4`, and `blueteeth-service --stats` running (Claude
starts it, from `service/`, release build). Devices: the TH80, the MX Master 3 and Xbox
controller #1, as in step 3.

**How latency is measured:** the node stamps each input report with its clock when it
arrives over Bluetooth. The service matches the node's clock to its own with a `PING`
5 times a second, and measures each report twice: when the service has it, and when it
has been handed to the USB/IP client (usbip-win2). Every 10 s it logs, per device, the
median, p95, p99 and range. The clock match is good to about ±0.2 ms (half the shortest
recent round trip, also logged). Not included: usbip-win2 and Windows' own processing
after that, and the device's own delay before sending.

## Steps

1. **Input.** Wake all three devices. Then:
   - Keyboard: open Notepad and type a line, including some media keys if the TH80 has
     them (volume).
   - Mouse: move the pointer, click, scroll.
   - Controller: press **Win+R**, run `joy.cpl`, select the controller, **Properties**:
     the sticks and buttons should move the test display.
2. **Output.** Press **Caps Lock** a few times on the TH80 (or the PC's own keyboard:
   Windows applies Caps Lock to every keyboard). The TH80's Caps Lock light should
   follow.
3. **Latency (M3b), 70 s:** use all three devices continuously together for 70 s (30 s
   for the first device plus 20 s each for the other two): stick circles and buttons,
   mouse circles, typing.
4. **Device off and on.** Switch the mouse off, wait 5 s, switch it on and move it. It
   should vanish from Windows and come back working.
5. **Node unplug.** Unplug node A's USB cable, wait 5 s, plug it back in. All its
   devices should vanish, then come back (Bluetooth devices reconnect once the node is
   up: wake them if needed).

## Pass

- Typing, pointer, clicks, scroll and the controller's sticks and buttons all work.
- The Caps Lock light follows.
- Latency: median and p99 low enough for gaming (judged by the owner; for reference, a
  wired USB device at 1 ms polling adds 0.5 ms on average). The log shows no seq gaps.
- Devices and the node come back after steps 4 and 5 without restarting the service.

## Known limits

- The controller appears as a generic "HID-compliant game controller" (DirectInput),
  not an Xbox controller: games that only use XInput won't see it yet. Xbox controller
  identity is later work (plan §6).
- No rumble test: Windows' generic HID game controller driver has no rumble path.
- Feature reports read by the host (`GET_REPORT`) are refused for now.

## Results

**2026-12-15, first run (node A, release build, `--stats`):**

- **Input:** keyboard, mouse and controller sticks/buttons worked in Windows.
- **Output:** the TH80's Caps Lock light followed Caps Lock.
- **Triggers: FAIL.** The Xbox controller's triggers don't show in `joy.cpl`. Its BLE
  descriptor reports them as Simulation Controls Accelerator/Brake, which Windows'
  generic HID game controller driver ignores. Passthrough can't fix this: the Xbox
  family profile (plan §6) is needed, and the owner made full Xbox function a v1
  must-have.
- **Latency (M3b), each device used in turn** (the owner skipped using all three at
  once). Bluetooth arrival → handed to the USB/IP client, per 10 s window; clock
  match within about ±0.17 ms:

  | Device | Median | p99 | Max |
  |---|---|---|---|
  | MX Master 3 | 0.37–0.56 ms | 0.93–1.40 ms | 2.3 ms |
  | Xbox controller | 0.52–0.82 ms | 0.73–1.27 ms | 4.8 ms (one report) |
  | TH80 | 0.40–0.49 ms | 0.46–0.72 ms | 0.72 ms |

  No seq gaps. Bluetooth → service is 0.05–0.1 ms less: the USB/IP hand-off costs
  about 0.1 ms.
- **Mouse off and on:** removed and re-added (new bus ID), worked.
- **Node unplug: partly FAIL.** All devices were removed and the node reopened (one
  failed fence while it was still booting, then fine). Controller and keyboard came
  back. The mouse reconnected over Bluetooth and its reports reached the service, but
  Windows didn't use them until the mouse was power-cycled. Cause: removing a device
  only closed its USB/IP connection, which usbip-win2 treats as a dropout: it kept the
  old ports, retrying, so Windows most likely still had the old devices with the same
  serials. **Fixed:** the service now detaches the port (`usbip detach -p`) and stops
  retries before dropping a device.

**Retest of the node unplug (22:50): still FAIL for the mouse,** but now the log showed
why. The mouse's descriptor, as announced after the replug, started with 24 mouse bytes
and then turned into the Xbox controller's descriptor: both devices reconnected at once,
and BTstack's LE HID client gave both the same place in its shared descriptor buffer (it
reserves "the space after the descriptors read so far", which assumes one device reads
at a time). Windows rejected the garbled descriptor (Code 10). **Fixed in the firmware:**
`hid_le` now starts the LE HID clients one at a time. Classic isn't affected: BTstack
runs its descriptor (SDP) queries one at a time.

**Second retest (22:54): PASS.** After the replug the mouse and controller reconnected
one second apart (the case that failed before), both with intact descriptors, and
Windows had both working without power-cycling anything. The owner confirmed the
mouse worked, and that the **Caps Lock light follows** (output reports work).

**Verdict: M4 PASSES for keyboard and mouse,** the plan's M4 scope: input, output
(Caps Lock LED), devices and node coming and going, latency well under the 1 ms wired
USB budget at the median. **Xbox controller: sticks and buttons work, triggers don't**,
which needs the Xbox 360 family profile (plan §6, now a v1 must-have).
