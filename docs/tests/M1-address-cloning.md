# M1 test: address cloning (go/no-go)

**What this proves (plan §7, M1):** the whole design rests on one question.
If two nodes share one Bluetooth identity (address, LE root keys and bonds),
will a device paired with node A reconnect to node B without pairing again?
If not, the roaming design has to change before we build more.

**Time:** about 20 minutes per device. Test at least one Classic device and
one BLE device if you have them; every model you can try helps.

**Already done by Claude (2026-12-15):** both nodes run `blueteeth_m1`. Node B
holds node A's identity: B's `addr` shows active address
`28:CD:C1:00:00:A1`, the same as A. So you only need to pair a device and
copy its bond (steps 2–4).

**Results so far:**

| Date | Device | Transport | Result |
|---|---|---|---|
| 2026-12-15 | Xbox Wireless Controller | BLE | **Pass**: stored keys on B, input received, and back to A. With both radios on, the race was harmless (see "Recognising a connection race") |
| 2026-12-15 | Epomaker TH80 keyboard (dual-mode; tested over Classic, `B4:EE:25:00:00:2A`) | Classic | **Pass**: Just Works pairing (no code), stored link key on A after a power cycle, stored link key on B with A's radio off, keystrokes received; repeated back to A, pass |

Both transports pass. More device models are welcome but not required.

The TH80 also advertises over BLE as "BT5.0 KB" (`F4:EE:25:00:00:2B`), separately from its Classic identity; that path is untested.

---

## Setup

- Node A: unique ID `2307530000006681`, usually COM3.
- Node B: unique ID `D04C810000004002`, usually COM6.
- Open a serial terminal on each (PuTTY, or the Arduino IDE serial monitor;
  any baud rate). Type `help` and press Enter to see the commands.
- LED: slow blink means idle, fast blink means scanning, solid means a
  device is connected.

> **Build with `export`:** it is left out of normal builds since firmware 0.14.8. Configure
> with `-DBLUETEETH_BOND_EXPORT=ON` and build `--target blueteeth_m1` for this test.
>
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

## Recognising a connection race (both radios on)

Until M7 adds coordination, two nodes in range both try to connect to a
bonded device as soon as it advertises. Tested with the Xbox controller on
2026-12-15. A race is **harmless**: the device always ends up with exactly
one working connection, and the losing node keeps its bond. It looks like
one of these two patterns.

**Pattern 1: the loser gets no answer** (the device took the other node's
connect request first). Seen once out of two.

```
 4.6s A  [le] bonded device advertising; connecting to 3C:FA:06:00:00:C2...
 4.6s B  [le] bonded device advertising; connecting to 3C:FA:06:00:00:C2...
 4.8s A  [le] 3C:FA:06:00:00:C2: connected
 5.1s A  [le] 3C:FA:06:00:00:C2: encrypted with STORED keys (no pairing)
14.6s B  [le] 3C:FA:06:00:00:C2 didn't answer; cancelling
14.7s B  [le] connection failed (status 0x02)
```

Signs: both nodes print `connecting to` within the same ~0.1 s. The loser
prints `didn't answer; cancelling` 10 s later, then `connection failed
(status 0x02)`. Status 0x02 comes from the cancel, not from the device.

**Pattern 2: both briefly connect** (the device heard both connect requests
and only answered one). Seen once out of two.

```
4.0s A  [le] bonded device advertising; connecting to 3C:FA:06:00:00:C2...
4.0s B  [le] bonded device advertising; connecting to 3C:FA:06:00:00:C2...
4.2s A  [le] 3C:FA:06:00:00:C2: connected
4.2s B  [le] 3C:FA:06:00:00:C2: connected
4.4s A  [le] 3C:FA:06:00:00:C2: link lost before encryption finished (status 0x13)
4.4s A  [le] 3C:FA:06:00:00:C2: disconnected (reason 0x3e)
4.5s B  [le] 3C:FA:06:00:00:C2: encrypted with STORED keys (no pairing)
```

Signs: both print `connected` at the same moment. Within about 0.2 s the
loser prints `link lost before encryption finished` and `disconnected
(reason 0x3e)`: 0x3E means "connection failed to be established" (Core 5.3,
Vol 1, Part F, 2.62). Before the 2026-12-15 log fix, the first of those
lines read `stored keys REJECTED (status 0x13)`; that was the same event.

**Either way:** exactly one node prints `encrypted with STORED keys` and
receives reports. `bonds` on the loser still lists the device.

**Not a race (a real problem):**
- `stored keys REJECTED` with status 0x05 or 0x06: the device refused the
  keys. Check that the bond was copied and the identity matches.
- `NEW pairing started` on a node that should already hold the bond.
- Both nodes receiving reports at the same time: a device that kept two
  connections. That would mean doubled input; it didn't happen with the
  Xbox controller.
- A device that connects, drops and reconnects over and over.

**Classic (one observation):** with both radios on, the TH80 paged the
shared address and only node A answered; node B printed nothing. One clean
result, not proof that Classic races are always harmless.

**Known cost:** in pattern 1 the losing node stops scanning until its 10 s
connect timeout, so it can't pick the device up during that time. M7 should
shorten the timeout (a successful connect took about 0.2 s) or let the PC
service decide which node connects.

## What to report back

For each device:
1. The model, and whether it is Classic or BLE (the scan line says
   `classic` or `le`).
2. Pass or fail for steps 3, 6 and 7.
3. B's lines from step 6, **with no export or import lines** and nothing
   that looks like a long hex key.
4. Anything odd, such as slow reconnects, a disconnect after a few seconds,
   or a device that needed a button press to reconnect.
