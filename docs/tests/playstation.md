# PlayStation controllers (plan §6 step 4)

`service/devices/src/profile/playstation/` presents a DualShock 4 (v1 054C:05C4, v2
054C:09CC), DualSense (054C:0CE6) or DualSense Edge (054C:0DF2) as the wired
controller's HID interface. The module docs say what is converted and how;
the research is `docs/research/controllers-playstation.md`.

## Results

| Date | Controller | Result |
|---|---|---|
| 2026-12-15 | — | **Pending:** the owner has no PlayStation controller. Unit tests cover report conversion both ways (with CRC32), the mode switch, touch frames, calibration reordering and CRC checks, feature answers, dropped pairing and firmware-update writes, and the DualSense rumble flag and lightbar handling |

## When a controller is available

1. Pair it with the node: hold Share+PS (DS4) or Create+PS (DualSense) until
   the lightbar flashes, then `pair <address>` on the node console.
2. Start the service with `--read-reports`. The log should say `exported as …
   (DualShock 4)` or `(DualSense)`, and the calibration and firmware reads
   should say `Ok`.
3. Check in Steam (Settings → Controller): buttons, sticks, triggers,
   touchpad, gyro, rumble and lightbar colour.
4. DualSense: check the adaptive triggers in a game that uses them (they're
   output bytes passed through unchanged).
5. Check the battery level Steam shows.

## Known limits

- No audio: no controller speaker, headset jack or audio-driven haptics
  (they need USB isochronous transfers).
- DS4: of 4 touch frames per Bluetooth report, the newest 3 are kept.
- DS4 v1 over Bluetooth may report an inverted yaw calibration
  (DS4Windows flips it); not handled until seen.
- Feature 0x12 / 0x09 carry the controller's address; the host address in
  DS4 0x12 is zeros.
- DS4 firmware info (0xA3) is answered only once read from the pad.
- Third-party "DS4-compatible" pads with other vendor IDs aren't matched.
