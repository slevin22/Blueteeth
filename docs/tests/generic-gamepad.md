# Generic gamepads as Xbox 360 controllers (plan §6 step 3)

`service/devices/src/profile/generic.rs` presents a standard Bluetooth gamepad as a
wired Xbox 360 controller. The module docs list what counts as a standard
gamepad and how its controls are mapped.

## Results

| Date | Pad | Result |
|---|---|---|
| 2026-12-15 | — | **Pending:** the owner has no generic pad. Unit tests cover an Android-style pad (Brake/Accelerator triggers, Consumer Back/Home in its own report), a DirectInput-style pad (buttons 9/10 as triggers), and the cases left as passthrough (wheel, under 10 buttons, Sony/Nintendo/Valve, keyboards) |

## When a pad is available

1. Pair it with the node (`pair <address>` on the node console).
2. Start the service. The log should say `exported as … (Xbox 360 controller,
   from a generic gamepad)`.
3. Open the controller check page and press every button, move both sticks to
   every edge and pull both triggers. Report any control that's missing or
   lands on the wrong Xbox button.
4. To keep the pad as it is, start the service with
   `--passthrough VID:PID` (from the log line, such as `2dc8:6006`).

## Known limits

- Buttons are mapped in the Android/Linux order. Pads that number their
  buttons differently (many DirectInput-mode pads) will have some buttons in
  the wrong place until a per-device table exists.
- No rumble: generic pads have no common rumble report.
- Buttons past 15 and any gyro aren't carried by an Xbox 360 controller.
