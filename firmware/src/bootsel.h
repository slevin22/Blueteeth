/*
 * The BOOTSEL button while the node runs (protocol/tunnel.md §17): a short
 * press starts pairing (pairing_button_start: look for about 20 s and pair
 * the first device found in pairing mode), a press held over 2 s cancels it.
 * Node setting 0x09 turns it off.
 *
 * The button shares a pin with the flash chip select, so reading it stops
 * flash access for a few microseconds, with interrupts off and the reading
 * code in RAM (the Pico SDK's documented get_bootsel_button pattern). It's
 * read every 100 ms from the BTstack run loop, where no flash write can be
 * under way, and not at all while a firmware update is received.
 *
 * Only in the tunnel image (it needs pairing.c).
 */

#ifndef ROAMBA_BOOTSEL_H
#define ROAMBA_BOOTSEL_H

// Starts reading the button. Call once, after the run loop is set up.
void bootsel_init(void);

#endif
