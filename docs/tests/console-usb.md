# Test: a Pimoroni as four wired Pro Controllers

Step 1 of [the plan](../console-usb-plan.md): does a Switch take one Pimoroni as four wired Pro Controllers? About
5 minutes, with a single button press that lasts 10 seconds. The image is `blueteeth_console_test`; Bluetooth and Wi-Fi
stay off, and it doesn't need the server.

It presses only L and R together, then the D-pad once each way, for one controller after another. Never A or Home, so
nothing is started or bought.

## Build

From `firmware`:

```powershell
cmake --preset pimoroni
```

```powershell
cmake --build --preset pimoroni --target blueteeth_console_test
```

The image is `%USERPROFILE%\.cache\blueteeth\firmware\pimoroni\blueteeth_console_test.uf2`.

## Steps

1. Hold **BOOTSEL** on a Pimoroni, plug it into the PC, and copy the `.uf2` onto the `RP2350` drive. The drive goes and
   the LED blinks slowly or stays on. A node loses its firmware by this, not its pairings or Wi-Fi network.
2. On the Switch: **System Settings → Controllers and Sensors → Pro Controller Wired Communication: On**.
3. Open **Controllers → Change Grip/Order**, and plug the Pimoroni into the Switch 2 itself.
   **Note:** does the LED stay on, and does the Switch show any controllers yet?
4. Press **BOOTSEL** once, briefly. The LED blinks fast for 10 seconds.
   **Note:** how many controllers join? Their grips are blue, red, yellow and green.
5. Put the Switch to sleep, wake it, and press **BOOTSEL** once more on the same screen.
   **Note:** do they come back?

| LED | Meaning |
|---|---|
| Slow blink | Nothing has asked for a controller's input |
| On | The console reads at least one controller |
| Fast blink | Pressing |

## Reading what the Switch asked

The image keeps what it was asked in flash, one log per start for the last 8 starts, 16 KB each. Unplug the
Pimoroni from the Switch, plug it into the PC with **BOOTSEL** held, then:

```powershell
picotool save -r 10C00000 10C20000 console-log.bin
```

It is text, with 0xFF where nothing was written. Rumble (0x10) isn't in it.

## Afterwards

Put the node's firmware back with **Flash Blueteeth** on Nodes → Set up and update, with the board in BOOTSEL.

## Results

2026-12-29, the owner's Switch 2: **all four joined.** The Switch showed none of them before they pressed
anything. After sleep they joined again only at the next press of L and R.

From the log, the same at both starts on the Switch:

- **Fast:** all four are set up within about 1.1 seconds of the board's start.
- **Every question is asked once,** except input mode (0x03), asked twice on purpose, so no answer was refused.
- **USB commands:** only `80 02` and `80 04`, two bytes long. It never asks `80 01`, `03` or `05`; a PC does.
  Subcommands come as 49 bytes.
- **At plug-in, in order** (once 0x48 00 came first): 0x03 30, 0x02, 0x08, flash 0x6000 (16 bytes) and 0x6050 (13),
  0x01, 0x03 30, 0x04, flash 0x6080 (24), 0x6098 (18), 0x8010 (24), 0x603D (25) and 0x6020 (24), 0x40 01, 0x30 00.
- **At joining:** 0x21, then 0x30 with the player's lights (01, 03, 07, 0F for players 1 to 4), 0x48 01, 0x01.
  Lights 00 mean connected but no player.
- **Motion** is asked for in the ordinary form (0x40 01) from the start.
- **0x01 carries the console's Bluetooth address.** The answer (nothing to pair) satisfies it. Keep the address out of
  logs that are shared, and of this file.
- **Sleep and wake:** the board started afresh between the two presses and never saw USB suspend, so the Switch's port
  most likely lost power.

## Step 3: one controller, through the server

Needs a server and a node with firmware 0.17.0 or later, the node on Wi-Fi, and one controller that is paired already.

Settings, until the window has them (step 5), as `POST` and `PATCH` to the server's API: the node's settings
`{"usb_port": "console"}`, and the device's `{"computer": "node:<the node's serial>"}`.

1. With the node on a charger or a PC and on **Wi-Fi**, make both settings. (From firmware 0.17.2, holding BOOTSEL for
   10 s makes the first one too, and the node no longer restarts.)
2. Unplug it, plug it into the Switch 2, and open Change Grip/Order.
3. With the controller, for about 10 seconds: hold L and R until it joins, then the D-pad each way, both sticks
   round once, and A.
4. Hold BOOTSEL for 10 seconds: it is a computer's node again.

Passes when the controller joins, each press shows once and nothing stays held. The server's log then has the delay:
"from a controller's node to the console: typically … ms". Over 40 ms, step 7 comes before step 4.

### Result

2026-12-29, an Xbox controller on another node, the console's node on Wi-Fi and plugged straight into the owner's
Switch 2: **it worked.** No test so far has used a dock.
From the controller's node to the console: typically 18 ms, 95 % within 70 ms, at worst 107 ms (33 changes in the
first 10 s). Under 40 ms, so step 7 isn't needed before step 4; the slowest ones are worth a look.

**Found:** after the setting made the node restart on the Switch, the Switch didn't see it ("console: nothing on the USB
port"), and opening Change Grip/Order again didn't help. Unplugged and plugged in again, it was seen 1.1 s after start.

Firmware 0.17.1 let go of the USB bus as it started, on the guess that the Switch never saw the node leave. It didn't
help: two restarts, and still nothing until it was unplugged. That code is out again. It looks as if the Switch, once it
has seen a computer's node on the port, ignores the port until something is unplugged; the exact cause isn't known.
So from 0.17.2 a node becomes a console's at its next start, not at once: choose it, unplug it, plug it into the Switch.
**Checked (0.17.3):** Console chosen on the PC with the 10 s hold, then moved to the Switch: seen the first time, 1.1 s
after it got power. An update over Wi-Fi while it was on the Switch (to 0.17.5) also worked, in 47 s.

### Start-up time (firmware 0.17.1)

Nearly all of it was joining Wi-Fi, on any Pico node. A start of 0.17.0 that took 54 s: it joined a weak access point
that gave no address, waited 30 s, lost its next try to its own disconnecting, waited 10 s, then tried three security
modes. 0.17.1 goes to the access point that last worked, signs off before a restart, repeats quickly, and asks for an
address every 0.5 s. Five restarts on the PC: **5.2 to 8.0 s** to an address. On the Switch,
the server had it back 9 s after one restart and 6 s after another. Keeping Bluetooth off meanwhile didn't
help, so it isn't done.
