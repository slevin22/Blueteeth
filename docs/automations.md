# Automations

Status: built 2026-12-24 (0.9.0). In the window: **Play → Automations**.

**When** something happens, **only if** conditions hold, **do** one or more things.

| When | Only if (optional) | Do |
|---|---|---|
| A game or program starts, ends or goes full screen on a PC | A room has devices connected, or none | Play devices on a PC, or on the room's PC |
| A device connects, goes to sleep or changes rooms | A PC is on, off or running a program | Send devices back to where they played before |
| A room gets its first device, or its last leaves | A device is in a room, or plays on a PC | Set the player number on the PC a device plays on, or a button profile |
| A PC comes on or goes off | Time of day, day of the week | Turn "Disable playing on this PC" on or off |
| Buttons are pressed; a battery is low; a set time | | Wake a PC; a node's Bluetooth on or off; a notification |

**Rooms** can be chosen in every part: a certain one, or "the room where it happened". Devices are one, a kind,
or everything in a room.

## Asking first (owner, 2026-12-24)

- **Ask first**, on by default: Yes or No in a pop-up on the PC concerned, which counts down.
- **Wait for**: 30 seconds unless changed.
- **On time out**: **Do nothing** (the default) or **Do it anyway**. A pop-up that can't be shown, as on a
  server nobody is signed in to, counts as a time-out.
- What it does is worked out again when it's answered or its time is up: a device moved by hand meanwhile stays.
  On a time-out its conditions have to hold still; after a Yes they don't.

## Rules

- **Once:** one server runs the automations for the cluster: the connected one with the lowest id, of those
  that know automations, 0.9.0 and later (`Computers::automation_runner`). Another takes over when it is offline.
- **No loops:** what an automation changes starts no other automation, and each waits a moment before it can
  run again. After a node's Bluetooth was turned on or off, that goes for its devices and its room too. A PC that
  was woken sets nothing off by coming on for 5 minutes; what else happens there does.
- **Only what happens:** a program that ran already when an automation first looked for it didn't start, and a
  clock set back doesn't bring a set time again.
- **People win:** a device moved by hand is left alone by automations until it next goes to sleep. What an
  automation moved, on any server, isn't by hand (`played_before` says where it moved it).
- **Put everything back** goes by what set it off that time: until that program ends, or that room is empty.
  Turning the automation off or removing it puts everything back too. What was changed by hand meanwhile stays.
  A PC that can't be reached, or whose tray icon says nothing, is taken to be as it was for 30 seconds; and
  in the first 30 seconds after the service starts nothing is put back, and only buttons set anything off.
- **Send back** goes to where the device was set to play before the last automation that moved it. While one
  that puts everything back is active, that's where it was before that one.
- **Try it** says what an automation would do, and does nothing. Diagnose lists each run, and why one didn't.
- **Only Blueteeth:** no action runs a program or a command. Home Assistant is told when one runs.

## Programs

The PC's tray icon looks at the programs, since a service can't see the desktop. It looks every 2 seconds, and
only while an automation goes by a program or full screen; it tells the service only which of the programs
asked for run, which are in full screen, and what it looked for. The programs with a window are listed only while
you choose one in the window.

- **Windows:** its own PowerShell stays open meanwhile (about 100 MB of memory). A window counts as full
  screen when it fills a whole screen exactly, with or without a border; a maximized one doesn't.
- **Linux:** `/proc` gives the programs, also Windows games under Proton. Full screen needs `xprop`, and is
  seen for X11 windows, which most games use under Wayland too.

Questions open in a corner without taking the keyboard or the focus from a game, and close when they're
answered anywhere: in the window too, on any PC, or on a phone signed in as an admin. They also close when their time is up or the
tray icon ends. On Linux they're notifications with buttons, closed with `gdbus` or `busctl`; without either, one
can stay until it's dismissed. Where `notify-send` is too old for buttons (before 0.8), a plain notification says to
answer in the Blueteeth window.

## How it works

- `service/config/src/automation.rs` has the rules (no I/O); `service/src/web/automations.rs` runs them once a second
  and on button presses, and keeps the questions and the last runs. Settings: `[automations.<id>]`, shared in
  the cluster. What there is to put back is in `[automations_active.<id>]` and `[played_before.<device>]`,
  shared too, so it holds across a restart or another server taking over.
- The tray: `tray/src/programs.rs`, and the questions in `tray/src/main.rs`. Its status has `watch`
  (`programs`, `full_screen`, `list`), `asks` and `tells`; it answers with `POST /api/v1/programs` and
  `POST /api/v1/automations/asks/<id>`.
- Only the PC a device plays on reads its battery. The others go by the level it says, for up to 10 minutes.
- A notification for one PC fails while that PC is off; it isn't shown on the others.
- Home Assistant has a **Last automation** sensor, with what it did in the attribute `did`.

## Limits

- Full-screen programs are seen by the tray, so it has to be running on that PC; on Linux not every desktop
  can tell.
- Waking a PC needs Wake-on-LAN turned on there, and the server that runs the automations in the same network;
  it sends to every network it is on, but not through virtual adapters.
