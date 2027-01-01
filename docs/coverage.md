# Coverage map

Nodes → **Coverage**: how well each node hears a controller in each place, and where none does. Built
2026-12-31; not yet tried with real controllers.

Stand where you play, name the spot, press **Measure here**. The same name again replaces the spot.

With rooms drawn on Home → Map → **Floor plan**, **Show it on the plan** puts the spot where you stand. The
plan then shows the signal there, of the best node or of one you choose, here and on the map. The colour round
a spot is a guess: only the spots were measured.

## What can be measured

A connected device is heard only by the node it's connected to, so the map can't simply listen with
every node:

- **Bluetooth LE** (Xbox, most mice and keyboards): after 6 s of readings the device is disconnected.
  As it calls to connect again, every node in reach hears it, and the service notes them all. It's away
  for some seconds, and some controllers need a button press to come back. Within 30 s, or the spot
  isn't saved.
- **Classic Bluetooth** (DualSense, DualShock 4, Switch controllers): only the node in use. The others
  are "not asked", which says nothing of how well they'd hear it.

Readings differ by some dB with how it's held, and by more between kinds of controller. Compare spots
measured with the same one.

## Where it is

`service/web/pages/coverage.js` measures (live readings from `GET /api/v1/signal`, then
`reconnect-bluetooth` and the device's `room` choice) and gives the advice. `service/src/web/coverage.rs`
keeps up to 64 spots in `coverage.toml` beside the settings, on the server they were measured with:
`POST /api/v1/coverage`, `PATCH /api/v1/coverage/<id>` (`{"place": {"floor", "x", "y"}}`, or null), `DELETE /api/v1/coverage[/<id>]`, `state.coverage`. Operators may measure.
