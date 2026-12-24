# Automations

Status: designed 2026-12-24 with the owner; not built yet.

**When** something happens, **only if** conditions hold, **do** one or more things.

| When | Only if (optional) | Do |
|---|---|---|
| A game or program starts, ends or goes full screen on a PC | A room has devices connected, or none | Play devices on a PC, or on the room's PC |
| A device connects, goes to sleep or changes rooms | A PC is on, off or running a program | Send devices back to where they played before |
| A room gets its first device, or its last leaves | A device is in a room, or plays on a PC | Set the player order, or a button profile |
| A PC comes on or goes off | Time of day, day of the week | Turn "Disable playing on this PC" on or off |
| Buttons are pressed; a battery is low; a set time | | Wake a PC; a node's Bluetooth on or off; a notification |

**Rooms** can be chosen in every part: a certain one, or "the room where it happened". Devices are one, a kind,
or everything in a room.

## Asking first (owner, 2026-12-24)

- **Ask first**, on by default: Yes or No in a pop-up on the PC concerned, which counts down.
- **Wait for**: 30 seconds unless changed.
- **On time out**: **Do nothing** (the default) or **Do it anyway**. A pop-up that can't be shown, as on a
  server nobody is signed in to, counts as a time-out.

## Rules

- **Once:** one server runs the automations for the cluster, the one that chooses rooms
  (`Computers::room_chooser`). Another takes over when it is off.
- **No loops:** what an automation changes starts no other automation, and each waits a moment before it can
  run again.
- **People win:** a device moved by hand is left alone by automations until it next goes to sleep.
- **Try it** says what an automation would do, and does nothing. Diagnose lists each run, and why one didn't.
- **Only Blueteeth:** no action runs a program or a command. Home Assistant is told when one runs.

## Limits

- Full-screen programs are seen by the tray, so it has to be running on that PC; on Linux not every desktop
  can tell.
- Waking a PC needs Wake-on-LAN turned on there, and a server that is on in the same network.
