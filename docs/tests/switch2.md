# Switch 2 controllers (plan §6 step 7)

Joy-Con 2 (L)/(R), the Switch 2 Pro Controller and the NSO GameCube
controller are BLE devices with Nintendo's own GATT service, not HID. Node
firmware 0.6 (`firmware/src/switch2.c`) connects them without pairing and
relays the service; the service (`service/devices/src/profile/switch/gen2.rs`) runs
their init and presents them as a wired Switch Pro Controller (057E:2009),
Joy-Con 2 (L)+(R) on one node merged into one, as for the original Joy-Con.
Research: `docs/research/controllers-nintendo.md` §9 and §13.

## Results

| Date | Controller | Result |
|---|---|---|
| 2026-12-16 | Joy-Con 2 pair, firmware 0.7.2 | **Passed** (owner: "All working"). Fixed on the way: the Joy-Con 2 never answers the CCCD discovery BTstack does before enabling notifications, so the node now writes each CCCD by handle (value handle + 1); and a timed-out LE connect no longer leaves the node stuck "busy connecting". The connect buzz was removed at the owner's request |
| 2026-12-15 | — | **Pending owner test** (Joy-Con 2 pair). Unit tests cover the init commands and retries, flash reads, the state → 0x30 conversion, stick calibration reordering, relayed-subcommand replies, rumble refresh and stop, and player lights |

## Owner test: Joy-Con 2 pair (about 3 minutes)

Flash firmware 0.6 first; stop the service while flashing.

1. Hold the sync button on the left Joy-Con 2 until its lights run. On the
   node console run `scan`; it should list it as an LE device. Then
   `pair <address>`. The console should say `[switch2] … Joy-Con 2 (L)
   connected (no pairing)` and then `… ready`.
2. Do the same for the right Joy-Con 2.
3. Start the service. The log should say `exported as … (Switch Pro
   Controller, from Joy-Con)` for the first and `joined …` for the second.
   Each Joy-Con should buzz once and show player 1.
4. Steam → Settings → Controller: one **Pro Controller**. Check every
   button, both sticks (centre and full travel: the calibration format is a
   guess), gyro (tilt; check each axis turns the right way and at the right
   speed), and rumble on each side.
5. Switch one Joy-Con off and on again (sync button): it should reconnect by
   itself and rejoin the same controller.

Things to note if wrong: stick range or drift (calibration format), gyro
axes or speed (axis mapping and scale), rumble too weak/strong or missing
(encoding), no `ready` line (GATT discovery or the MTU), and anything the
node prints between `connected` and `ready`.

## Known limits

- A controller calls the nodes when a button is pressed only once it has done
  Nintendo's own pairing (command 0x15, `gen2_host.rs`), which pairing from
  the window runs. It replaces the controller's Switch 2. One paired before
  that, or with a node's console or button, needs its sync button, near the
  node that paired it. Whether it also needs an
  encrypted link to wake (bluepad32 says so, deskpuck not) is to be seen.
- 2026-12-25, Joy-Con 2 pair, first test build: partly works (owner). They
  sometimes switched off before pairing ended, or before they had stored the
  nodes. Since then the storing comes first, goes on after a drop, and a
  pairing that fails starts over for 40 s, so holding sync again is enough.
- Rumble uses fixed frequencies: amplitude only.
- The C button (Joy-Con 2 R), GL/GR (Pro 2) and the GameCube analog
  triggers are dropped; the mouse sensor is off.
- NSO GameCube rumble and the Pro 2's second actuator are untested guesses.
