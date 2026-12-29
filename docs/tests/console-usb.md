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
3. Open **Controllers → Change Grip/Order**, and plug the Pimoroni into the dock's USB port.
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
Pimoroni from the dock, plug it into the PC with **BOOTSEL** held, then:

```powershell
picotool save -r 10C00000 10C20000 console-log.bin
```

It is text, with 0xFF where nothing was written. Rumble (0x10) isn't in it.

## Afterwards

Put the node's firmware back with **Flash Blueteeth** on the Firmware page, with the board in BOOTSEL.

## Results

2026-12-29, the owner's Switch 2: **all four joined.** Not noted yet: whether the Switch shows controllers before they
press anything, whether they come back after sleep, and the log.
