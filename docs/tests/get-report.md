# GET_REPORT through the tunnel (plan §6 step 2)

Firmware 0.5 and the service read reports from devices (`protocol/tunnel.md`
§4.2). Run the service with `--read-reports`: it reads every input and feature
report a device declares when it connects, and logs each answer:

```text
node … dev 0: report type 1 ID 1: Ok 0100800080008200820000000000000000
```

## Results

| Date | Device | Transport | Result |
|---|---|---|---|
| 2026-12-15 | Xbox Wireless Controller (045E:0B13) | LE | **PASS**: input report 1 read, sticks centred |
| — | TH80 keyboard | Classic | **Pending (needs the owner):** wake the keyboard after the node restarts, then check the log for `report type 1` lines |

None of the owner's devices declares a feature report, so feature reads are
checked only by the unit tests and test vectors until a PlayStation or Steam
controller is available.

## Known limits

- A Classic device that never answers leaves BTstack waiting, so that device's
  later `GET_REPORT`s and control-channel `SET_REPORT`s are refused (`busy`)
  until it reconnects. Interrupt-channel output (rumble, LEDs) still works.
- While an LE read is running, a feature write to the same device can be
  refused by BTstack's GATT client (one query at a time per link).
- The service doesn't yet forward Windows' own GET_REPORT requests to the
  device: profiles read what they need at connect and answer from that.
