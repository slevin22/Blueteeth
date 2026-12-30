/*
 * The BOOTSEL button while the node runs (protocol/tunnel.md §17): a short
 * press starts pairing (pairing_button_start: look for about 20 s and pair
 * the first device found in pairing mode), a press held over 2 s cancels it.
 * Node setting 0x09 turns it off. Held 5 s on a Wi-Fi node it also asks for
 * Wi-Fi setup (node_page_setup_start), which starts only if no network is
 * stored or the stored one hasn't been joined for 3 minutes. Held 10 s on a
 * board that can be a console's node, it switches the USB port between computer
 * and console (console_node_switch).
 *
 * The button shares a pin with the flash chip select, so reading it stops
 * flash access for a few microseconds, with interrupts off and the reading
 * code in RAM (the Pico SDK's documented get_bootsel_button pattern). It's
 * read every 100 ms from the BTstack run loop, where no flash write can be
 * under way, and not at all while a firmware update is received.
 *
 * What the presses do is in bootsel.c for every board; reading the button is
 * each board's own (bootsel_pico.c; the ESP32's in esp32/main/button.c, whose
 * button is on a pin of its own).
 *
 * Only in the tunnel image (it needs pairing.c).
 */

#ifndef BLUETEETH_BOOTSEL_H
#define BLUETEETH_BOOTSEL_H

#include <stdbool.h>

// Starts reading the button. Call once, after the run loop is set up.
void bootsel_init(void);

// The board's own part: whether the button is pressed. False if it can't be
// read now; what was read last then still counts.
bool bootsel_read(bool *pressed);

#endif
