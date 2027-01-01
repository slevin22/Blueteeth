# Steam Controllers (plan §6 step 6)

`service/devices/src/profile/steam.rs` presents a Steam Controller (2015, BLE
firmware) or Steam Controller (2026) as a wired Xbox 360 controller. The
module docs give the mapping; the research is
`docs/research/controllers-steam-xbox-generic.md` §1-§2.

## Results

| Date | Controller | Result |
|---|---|---|
| 2026-12-15 | — | **Pending:** the owner has no Steam Controller. Unit tests cover lizard-mode writes (framing and spacing), 2015 segment reassembly and chunk masks, lost segments, button/stick/trigger mapping for both models, 2015 pad-buzz rumble and 2026 rumble refresh and stop |

## When a controller is available

1. 2015 controller: it must have the BLE firmware (flashed from Steam).
   Pair it in BLE mode (hold Y while turning on), then `pair <address>`.
   2026 controller: pair over Bluetooth as usual.
2. Start the service with `--read-reports`. The log should say `exported as
   … (Xbox 360 controller, from a Steam Controller…)`.
3. The controller should stop acting as a mouse and keyboard within a
   second (lizard mode off).
4. Check in a gamepad tester: buttons, triggers, sticks; 2015: left pad
   click directions as the D-pad, right pad as the right stick.
5. Check rumble (2026: motors; 2015: trackpad buzz).

## Unconfirmed

- 2026: whether its 65-byte command feature report can be written over
  BLE as one GATT write (needs a large enough ATT MTU).
- 2015: the buzz mapping is Blueteeth's own; strength may need tuning.
- The node's error answer to a refused write isn't retried.
