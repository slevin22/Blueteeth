# Switch Pro Controller and Joy-Con pair (plan §6 step 5)

`service/devices/src/profile/switch/` presents a Switch Pro Controller, or a Joy-Con
(L) and (R) merged, as a wired Pro Controller (057E:2009). The module docs
say what is answered locally, forwarded or kept back; the research is
`docs/research/controllers-nintendo.md` §2-§4 and §12.

## Results

| Date | Controller | Result |
|---|---|---|
| 2026-12-25 | Joy-Con pair | **Pending owner test**. Motion stays on whatever the PC asks (browsers and Steam turned it off), the Test page shows each half's, and both halves are given the player number together |
| 2026-12-16 | firmware 0.7.1, service 8fe23bd | **Passed** (Joy-Con pair, node A). Both Joy-Cons pair (after the 0.7.1 fix: `pair` drops an old link key, which a Joy-Con forgets when its sync button is held, otherwise the HID channel is refused with L2CAP 0x66) and merge into one Pro Controller. Steam shows buttons and sticks. Gyro: motion data from the left Joy-Con flows once Steam turns the sensor on (gyro calibration open); Steam turns it off (0x40 00) when nothing uses it, as with a real Pro Controller. Rumble reaches both Joy-Cons from a browser's Gamepad API, each side its own actuator; Steam's test-screen rumble button sends nothing to the controller (Steam's side). Right Joy-Con off: the left keeps the controller; on waking, both merge again. HOME light: commands answered; not checked by eye (owner doesn't need it). Found and fixed on the way: the service stopped reading a node 10 s after opening unless `--stats` was on, and opening a node whose send queue was full lost its answers (PONG, device list) |
| 2026-12-15 | — | **Pending owner test** (Joy-Con pair). Unit tests cover the Bluetooth init and flash cache, retries, rumble spacing, the USB handshake, local and relayed subcommand replies, kept-back subcommands, the Joy-Con merge (buttons, sticks, calibration, rumble split, HOME light) and half a pair |

## Owner test: Joy-Con pair (about 2 minutes)

1. Pair each Joy-Con with the node: hold its sync button (the small one on
   the rail) until the lights run, then `pair <address>` on the node
   console. Do the left first, then the right.
2. Start the service. The log should say, for the left, `exported as …
   (Switch Pro Controller, from Joy-Con)` and `Switch controller ready`; for
   the right, `joined …` and `Switch controller ready`.
3. The Joy-Con lights should stop running and show player 1.
4. Steam → Settings → Controller: one **Pro Controller** should appear.
   Check every button except SL/SR, both sticks, gyro (tilt the left
   Joy-Con), rumble on each side, and the HOME light (Steam sets it).
5. Switch the right Joy-Con off (hold sync briefly or let it sleep): the
   log should say `left …; the other Joy-Con keeps it`, and the left half
   keeps working. Wake it again: it should join the same controller.

## Known limits

- SL and SR are dropped (a Pro Controller has no such buttons).
- Motion comes from the left Joy-Con only (its axes are the Pro
  Controller's); the right one's motion is not used.
- Joy-Con are paired by node: an L and R on different nodes stay apart.
- NFC/IR (report 0x31) and the NSO controllers (SNES, N64, Genesis) are not
  handled; NES Joy-Con are merged like Joy-Con, without sticks.
- Third-party "Pro Controller" pads that don't answer the init carry on
  with whatever answered; untested.
