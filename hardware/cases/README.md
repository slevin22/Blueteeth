# Printable node cases

Snap-together cases for two node boards. No screws and no metal, so nothing sits over the antenna.

| | Pimoroni Pico Plus 2 W | Raspberry Pi Pico W |
|---|---|---|
| Print | [3MF](pico-plus-2-w-case.3mf) | [3MF](pico-w-case.3mf) |
| Edit | [STEP](pico-plus-2-w-case.step) | [STEP](pico-w-case.step) |
| Buttons in the lid | BOOT and RESET | BOOT (the board's BOOTSEL) |
| USB | USB-C | micro-USB |
| Size, slim tray | 25.7 x 55.7 x 11.5 mm | 25.7 x 55.7 x 10.3 mm |
| Size, deep tray | 25.7 x 55.7 x 17.7 mm | 25.7 x 55.7 x 17.5 mm |

The Pico 2 W should fit the Pico W case: its datasheet shows the same outline, port, button and light.

## Check first

**Nobody has printed these yet.** Treat the first one as a test fit. They come from the makers' drawings,
and these sizes are estimates, so measure your board:

- **Pimoroni board thickness:** 1.2 mm assumed. A thicker one, such as 1.6 mm, may stop the lid closing.
- **Pimoroni BOOT button:** its centre is taken as 12.45 mm from the board's USB edge and 3 mm from its
  centre line.
- **Both boards:** the height of the button switches (2 mm) and of the USB port (3.2 mm for USB-C, 2.9 mm
  for micro-USB).

## Print

- **Print the lid and one tray.** Slim is for a bare board, deep for header pins facing down. The 3MF
  holds both trays, so remove the one you don't need.
- **Use PETG.** The lid's springy buttons may crack in PLA.
- The 3MF is laid out for a Bambu A1, P1 or X1 bed, with 3 walls and 20% infill. No supports.

## Assemble

1. Unplug the board. Lay it in the tray, buttons up, with the USB port at the notched end, and press it
   in gently. Thin ridges grip its edges. If it takes real force, shave them a little.
2. Match the lid's USB opening to the port, and press along both long sides until it clicks.
3. Press the buttons gently, and feel for each switch's click. Don't press them on a bare lid: with no
   board behind them they can crack.

**To open it,** unplug it, then twist a coin in the slot at the end away from the USB port.
