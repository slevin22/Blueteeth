# Printable node cases

Snap-together cases for two node boards. No screws and no metal, so nothing sits over the antenna.

| | Pimoroni Pico Plus 2 W | Raspberry Pi Pico W |
|---|---|---|
| Print | [3MF](pico-plus-2-w-case.3mf) | [3MF](pico-w-case.3mf) |
| Edit | [STEP](pico-plus-2-w-case.step) | [STEP](pico-w-case.step) |
| Buttons in the lid | BOOT (triangle) and RESET (circle) | BOOTSEL (triangle) |
| USB | USB-C | micro-USB |
| Size, slim tray | 26.9 x 56.3 x 11.5 mm | 26.9 x 56.3 x 10.3 mm |
| Size, deep tray | 26.9 x 56.3 x 17.7 mm | 26.9 x 56.3 x 17.5 mm |

The Pico 2 W should fit the Pico W case: its datasheet shows the same outline, port, button and light.

## Check first

**Treat your first print as a test fit.**

- **Pimoroni:** printed in PLA. It clicks shut and opens well.
- **Pico W:** not printed yet. It has the same walls and similar snaps. Its sizes come from Raspberry Pi's
  drawing, apart from the height of the button switch (2 mm) and of the micro-USB port (2.9 mm), which are
  estimates.

## Print

- **Print the lid and one tray.** Slim is for a bare board, deep for header pins facing down. The 3MF
  holds both trays, so remove the one you don't need.
- **PLA or PETG.** The snaps are sized for PLA. PETG bends more before it cracks, and should open more
  easily. PLA softens at around 55 to 60 °C, so keep a PLA case out of a hot car or strong sun.
- **Print at the hotter end of your filament's range,** so the layers bond well. An earlier version split
  between layers when it was opened.
- The 3MF is laid out for a Bambu A1, P1 or X1 bed, with 3 walls and 20% infill. No supports.
- **Add a 5 mm outer brim** in your slicer, on a clean bed, so the corners stay down. Check that they
  did: a lifted corner can stop the lid closing.

## Assemble

1. Unplug the board. Lay it in the tray, buttons up, with the USB port at the notched end, and press it
   in gently. Thin ridges grip its edges. If it takes real force, shave them a little.
2. Match the lid's USB opening to the port, and press along both long sides until it clicks.
3. Press the buttons gently, and feel for each switch's click. Don't press them on a bare lid: with no
   board behind them they can crack.

**To open it,** unplug it, then twist a coin gently in the slot at the end away from the USB port, a little
at a time. If it won't move, don't force it.
