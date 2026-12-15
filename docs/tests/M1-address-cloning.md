# M1 test: address cloning (go/no-go)

**What this proves (plan §7, M1):** the whole design rests on one question.
If two nodes share one Bluetooth identity (address, LE root keys and bonds),
will a device paired with node A reconnect to node B without pairing again?
If not, the roaming design has to change before we build more.

**Time:** about 20 minutes per device. Test at least one Classic device and
one BLE device if you have them; every model you can try helps.

**Already done by Claude (2026-12-15):** both nodes run `bt_roam_m1`. Node B
holds node A's identity: B's `addr` shows active address
`28:CD:C1:00:00:A1`, the same as A. So you only need to pair a device and
copy its bond (steps 2–4).

---

## Setup

- Node A: unique ID `2307530000006681`, usually COM3.
- Node B: unique ID `D04C810000004002`, usually COM6.
- Open a serial terminal on each (PuTTY, or the Arduino IDE serial monitor;
  any baud rate). Type `help` and press Enter to see the commands.
- LED: slow blink means idle, fast blink means scanning, solid means a
  device is connected.

> **Keys warning:** `export` prints link keys. Copy them straight from one
> terminal to the other, and don't save, paste or share them anywhere else.
> Delete any terminal log afterwards.

## Steps

1. **Unpair the device from everything else** (PC, phone, console), so it
   only knows the nodes.
2. **Pair with node A:** put the device in pairing mode, type `scan` on A,
   then `pair <address>` with the address from the scan list.
   - Keyboards: A prints `type 123456 on the keyboard, then press Enter`.
   - Expect `pairing complete` (Classic) or `paired and bonded` (LE),
     then `HID connected` / `HID service connected`, then `[hid ...] report`
     lines when you use the device.
3. **Check a reconnection to A:** turn the device off and on (or let it
   sleep and wake it). A should print `encrypted with a STORED link key (no
   pairing)` (Classic) or `encrypted with STORED keys (no pairing)` (LE).
4. **Copy to B:** on A type `export`. Between the two `---` lines are an
   `id ...` line and one line per bond. On B type `import ` followed by each
   line except the `id` line (B already has it), then `reboot`. Type `bonds`
   on B; the device should be listed.
5. **Take A away:** type `radio off` on A (or unplug it).
6. **The test:** turn the device off and on, or wake it.
   - **Classic:** the device pages the shared address; B should print
     `is connecting; accepting`, then `encrypted with a STORED link key (no
     pairing)`.
   - **LE:** the device advertises; B should print `bonded device ...
     advertising; connecting to`, then `encrypted with STORED keys (no
     pairing)`.
   - Then `[hid ...] report` lines as you use it.
7. **Back again:** `radio off` on B, `radio on` on A, wake the device. It
   should reconnect to A the same way.

## Pass

- Step 6 shows **STORED** keys on B, with no `NEW pairing` and no passkey
  prompt, and B receives reports.
- Step 7 works too.

## Fail signs

- `NEW pairing started`, a passkey prompt, or `pairing failed` on B.
- `stored keys REJECTED`, or `encryption failed`.
- The device never connects to B (nothing printed within 30 s of waking it).

## What to report back

For each device:
1. The model, and whether it is Classic or BLE (the scan line says
   `classic` or `le`).
2. Pass or fail for steps 3, 6 and 7.
3. B's lines from step 6, **with no export or import lines** and nothing
   that looks like a long hex key.
4. Anything odd, such as slow reconnects, a disconnect after a few seconds,
   or a device that needed a button press to reconnect.
