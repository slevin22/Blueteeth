# M0 test: toolchain and board bring-up

**What this proves (plan §7, M0):** that our toolchain builds firmware that
runs on the Pimoroni Pico Plus 2 W, that BTstack starts on its radio, and
what the board's factory Bluetooth address is. M1 uses that address as the
shared address for every node.

**Time:** about 5 minutes. Claude can do steps 2 and 4 itself when the board
is plugged into the PC it runs on.

---

## Steps

1. Build: in the project's `firmware` folder, run `cmake --preset pimoroni`
   and then `cmake --build --preset pimoroni --target blueteeth_m0`. The image is
   `%USERPROFILE%\.cache\blueteeth\firmware\pimoroni\blueteeth_m0.uf2`.
2. Flash: hold **BOOTSEL**, plug the board in, then release. A drive called
   `RP2350` appears. Copy `blueteeth_m0.uf2` onto it. The drive disappears and
   the board restarts.
3. **Expected:** the board's LED blinks, on for half a second and off for half
   a second.
4. Read the logs: the board is now a USB serial device (a new COM port in
   Device Manager under **Ports (COM & LPT)**). Open it in any serial terminal
   (PuTTY, or the Arduino IDE's serial monitor); the baud rate doesn't matter.
   Within 10 seconds you should see:

   ```
   [m0] board pimoroni_pico_plus2_w_rp2350, unique ID ..., uptime ... s
   [m0] Bluetooth address XX:XX:XX:XX:XX:XX
   ```

   The HCI dump is now off by default. It is a debug option
   (`-DBLUETEETH_DEBUG_HCI_DUMP=ON`) because it prints keys.

A board already running Blueteeth firmware can be flashed without BOOTSEL:
`picotool load -x <file>.uf2 -t uf2 --ser <unique ID> -f`.

## Pass

- The LED blinks.
- The status line repeats every 10 seconds.
- A Bluetooth address is shown, not "Bluetooth not ready yet".

## What to report back

1. Whether the LED blinks.
2. The `[m0]` lines, especially the Bluetooth address. Record it in
   `HANDOFF.md` as node A's factory address.
3. If anything else appears (errors, a hang, no COM port), copy it exactly.
