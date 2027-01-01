# Wii U Pro Controller (plan §6 step 8)

The Wii U Pro Controller has no wired form, so `service/devices/src/profile/wii.rs`
presents it as an Xbox 360 controller. It pairs with the Wii binary PIN,
which node firmware 0.7 answers (`firmware/src/hid_classic.c`). Research:
`docs/research/controllers-nintendo.md` §8.

## Results

| Date | Controller | Result |
|---|---|---|
| 2026-12-15 | — | **Untested on hardware** (the owner has none). Unit tests cover matching, the init (acks, ID read, mode, mode again after a status report), register write/read layout, the control mapping and rumble/LEDs |

## Test, if one turns up (about 2 minutes)

1. Flash firmware 0.7 or later. Press the red sync button on the back of
   the controller, run `scan`, then `pair <address>`. The console should say
   `… asked for a PIN; answering with our address (Wii pairing)`.
2. Start the service: `exported as … (Xbox 360 controller, from a Wii U Pro
   Controller)` and a log line with the extension ID (expect
   `00 00 a4 20 01 20`).
3. Check in a gamepad tester: face buttons by position (bottom = A), L/R
   bumpers, ZL/ZR as full triggers, −/+/HOME as Back/Start/Guide, stick
   clicks, both sticks (full travel; up is up), rumble, and player light 1.
4. Switch it off and press a button: it should reconnect by itself.

## Known limits

- ZL and ZR are digital (the controller has no analog triggers).
- Stick range is taken as ±0x400 around 0x800, without calibration.
- Wii Remotes (with or without extensions) are not handled; they pass
  through as HID.
