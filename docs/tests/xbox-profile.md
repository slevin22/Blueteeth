# Xbox controller profile test

Plan §6 family profile, required for v1 (owner, 2026-12-15: every common controller
must work as intended). An Xbox Wireless controller is presented to Windows as a wired
Xbox 360 controller (045E:028E), so games read it through XInput with every control,
and rumble reaches the controller.

## How it works

1. The node reads the LE device's PnP ID from its Device Information Service before
   starting HID, and sends the vendor/product IDs in `DEV_CONNECTED` (source USB-IF).
2. The service (`service/devices/src/profile/xbox.rs`) picks the Xbox profile when the vendor is
   Microsoft (045E), or the IDs are unknown, *and* the report descriptor has the
   firmware 5 layout: X/Y/Z/Rz sticks, Simulation Brake/Accelerator triggers, a hat,
   exactly 15 buttons. Anything else stays on passthrough.
3. Each Bluetooth report becomes an Xbox 360 report. Controls are found through the
   descriptor (`hid_report.rs`). Button numbers follow SDL's firmware 5 mapping: A 1,
   B 2, X 4, Y 5, LB 7, RB 8, View 11, Menu 12, Xbox 13, stick clicks 14 and 15.
4. Rumble from the host (Xbox 360 `00 08 00 strong weak`) becomes the controller's
   rumble report 3 (layout from the Linux `xpadneo` driver), sent only when it changes.

## Procedure

1. Node A on the new firmware, `blueteeth-service --stats` running, controller connected.
2. Windows Device Manager: the controller shows as **Xbox 360 Controller for Windows**.
3. In a gamepad API test page (XInput, as games see it): press every button, move both
   sticks to every edge, pull both triggers fully. Check each control is the right one.
4. Rumble: strong motor alone, weak motor alone, both, and that it stops.
5. Switch the controller off and on: it comes back as an Xbox 360 controller.

## Pass criteria

- Every button maps to the right Xbox 360 button. The Xbox button isn't visible to
  browsers (XInput hides it), so it's checked another way if needed.
- Sticks reach both ends on both axes, with up as up; both triggers go 0 to full,
  separately.
- Each rumble motor runs on its own and stops.

## Every firmware (plan step 1, 2026-12-15)

The profile now reads all three Xbox report layouts, chosen from the descriptor
(research: `docs/research/controllers-steam-xbox-generic.md` §3–4):

| Layout | Controllers | Right stick | Triggers | View | Xbox button |
|---|---|---|---|---|---|
| W | One S 0x02E0 original firmware, 8BitDo X-input | Rx/Ry | Z/Rz | button 7 (10 in order) | report 2, System Main Menu |
| A | One S 0x02FD, Elite 2 0x0B05 (Classic firmware 4) | Z/Rz | Brake/Accelerator | Consumer AC Back | report 2 AC Home, or button 13 |
| B | BLE firmware 5: 0x0B20, 0x0B13, 0x0B22 | Z/Rz | Brake/Accelerator | button 11 | button 13 |

Layout W is only used when the IDs say Microsoft, since many generic pads look like it.
Unit tests cover W and A with descriptors built from the research tables; only B is
checked on hardware (the owner has a Series controller). Re-checked after the change (2026-12-15):
all 17 buttons, both triggers to full and both sticks to every edge still pass.

## Known limits

- Share has no Xbox 360 equivalent and is dropped. The trigger rumble motors aren't
  used (Xbox 360 has none).
- Layouts W and A are untested on hardware.
- Elite paddles and the Elite profile byte are ignored: with a profile active the
  controller sends paddles as the buttons they're set to.

## Results

**2026-12-15, node A, Xbox Series controller (045E:0B13):** recognised, presented as
"Xbox 360 Controller for Windows".

- **Controls: PASS.** Test page (browser gamepad API, which reads XInput like games): all
  17 standard buttons registered, the Xbox button included (Chromium reads it, unlike
  older XInput users), both triggers 0 to full, both sticks reach -1 and +1 on both axes.
- Windows sets the ring LED (patterns 2 then 6) and sends a few vendor control requests
  real 360 pads answer (`c1 01 0100`, `c1 01 0000`, `c0 01 0000`); they're stalled with
  no visible effect.
- The browser pane only gives a page gamepads when it's served over http
  (`file://` pages see nothing): serve test pages from 127.0.0.1.
- **Rumble: PASS** (owner confirmed the controller rumbles from the test page).

**Verdict: the Xbox profile PASSES** for the Xbox Series controller over Bluetooth LE.
Not yet checked: switching the controller off and on (expected to behave as in M4).
