# M3a test: radio capacity (go/no-go, part 1)

**What this proves (plan §7, M3):** whether one node's radio can hold several devices at
once without their reports slowing down or bunching up. If it can't, the plan's fallback
is 2 nodes per room, which means buying more boards.

M3 is split in two. This part measures on the node itself: when each report arrives over
Bluetooth. Part 2 (M3b) measures end-to-end latency through the tunnel to the PC once the
tunnel exists (M4).

**Devices available (2026-12-15):** 4 of the plan's 5; 3 used for now.

| Device | Transport | Kind |
|---|---|---|
| Xbox Wireless Controller #1 (`3C:FA:06:00:00:C2`) | BLE | controller, already paired |
| Xbox Wireless Controller #2 | BLE | controller, **deferred**: the owner doesn't want to unpair it from another host yet |
| Logitech MX Master 3 | BLE | mouse; paired on a spare Easy-Switch channel, so its other pairings stay |
| Epomaker TH80 (`B4:EE:25:00:00:2A`) | Classic | keyboard, already paired |

Connections 4 and 5 stay unverified until controller #2 (and one more device) can be used.

**Time:** about 30 minutes, with Claude driving the node.

---

## How the measurement works

Devices only send reports when something changes, so a report gap means something only
while the device is in use. The node timestamps every input report, in microseconds:

- gaps under 100 ms are **streaming** gaps and give the rate and jitter;
- longer gaps are **idle** (you stopped moving) and are only counted.

`stats` on the node's console prints, per device:
- the report rate while streaming;
- the mean gap;
- the **jitter** (standard deviation of the gaps);
- the 99th-percentile and worst gap.

`stats reset` starts a new measurement. The sampled report lines are off unless `reports on`
turned them on; `reports off` stops them so printing can't disturb the timing. On connection, the node also logs each BLE device's
**connection interval**, and each Classic device's **sniff interval** when it enters sniff
mode. Both cap how often a device can send.

**Keep devices moving** during a run:
- controllers: sticks moving continuously;
- mouse: moving continuously;
- keyboard: type steadily. A keyboard sends a report only when a key goes down or up,
  so its rate shows your typing, not the radio. What matters for it is that nothing
  gets lost or delayed.

Node B's radio stays **off** for the whole test, so everything connects to node A.

---

## Steps

Each run is one message. Claude starts a watch on node A and asks for `stats` at the end.
The window is 30 s for one device plus 20 s for each extra device.

1. **Pair** the MX Master 3 with node A (scan, pair), on a spare Easy-Switch channel.
2. **Baselines**, one device on at a time (the others off), 30 s each:
   controller #1, the mouse, then the keyboard.
3. **All 3 connected, one moving:** with everything on, move one device at a time,
   about 15 s each. This shows whether merely holding connections costs capacity.
4. **All 3 connected, controller and mouse moving at once:** one controller stick and
   the mouse, for the whole window. This is the heaviest load available for now.
   (With controller #2: both controllers at once, one in each hand.)

## Pass

Compared with each device's own baseline:
- the report rate stays within about 10%;
- the 99th-percentile gap stays within about 2× the baseline (or under 50 ms, if
  that's larger);
- no disconnects, and every device that's on stays connected.

## Results

| Run | Device(s) | Interval | Rate | Mean | Jitter | p99 | Max | Notes |
|---|---|---|---|---|---|---|---|---|
| Baseline | Controller #1 alone | 15 ms (after update from 30 ms) | 33/s | 30.2 ms | 4.7 ms | 46 ms | 61 ms | Device sends every ~30 ms, not every 15 ms interval |
| Baseline | MX Master 3 alone | 7.5 ms | 132/s | 7.5 ms | 0.9 ms | 9 ms | 45 ms | One report per connection event |
| Baseline | TH80 alone (Classic) | sniff not logged (already connected) | typing | 28.4 ms | 21.1 ms | 91 ms | 90 ms | Rate and gaps follow the typing |
| All 3, one moving | Controller #1 | 15 ms | 33/s | 29.9 ms | 2.5 ms | 45 ms | 45 ms | |
| All 3, one moving | MX Master 3 | 7.5 ms | 131/s | 7.5 ms | 1.5 ms | 15 ms | 36.5 ms | p99 up 6 ms, within limits |
| All 3, one moving | TH80 | | typing | 24.4 ms | 17.6 ms | 76 ms | 90 ms | |
| All 3, controller + mouse together | Controller #1 | 15 ms | 33/s | 29.9 ms | 2.3 ms | 45 ms | 45 ms | |
| All 3, controller + mouse together | MX Master 3 | 7.5 ms | 132/s | 7.5 ms | 1.1 ms | 9 ms | 52 ms | 9,240 reports; one gap over 50 ms |

**Verdict (2026-12-15): PASS for 3 devices** (2 BLE streaming, 1 Classic connected). No
device lost rate, every p99 stayed within its limit, and nothing disconnected. The heaviest
load (controller and mouse streaming together) was indistinguishable from the baselines.

**Not yet shown:** 4 and 5 connections, and two controllers streaming at once. The radio had
clear headroom at 3: the mouse alone uses every 7.5 ms connection event without losing any,
while sharing the radio. Rerun step 4 with controller #2 when it's available.

**Note for later:** the Xbox controller sends every ~30 ms (33/s) even on a 15 ms interval.
Whether a different requested interval changes that is a latency question for M4/M8, not
capacity.
