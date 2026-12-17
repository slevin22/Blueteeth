/*
 * ESP32 boards Blueteeth builds for (docs/esp32.md). One is chosen at build
 * time with -DBLUETEETH_ESP32_BOARD=<name> (../CMakeLists.txt). Every board
 * here is an original ESP32 (Bluetooth Classic) with 4 MB of flash or more.
 */

#ifndef BLUETEETH_ESP32_BOARDS_H
#define BLUETEETH_ESP32_BOARDS_H

#if defined(BLUETEETH_ESP32_BOARD_ATOM_U)
// M5Stack ATOM U: ESP32-PICO-D4, 4 MB, FTDI FT232R on a USB-A plug, one
// SK6812 RGB LED under the button, the button on GPIO 39 (pulled up on the
// board; reads low when pressed).
#define BOARD_LED_GPIO      27
#define BOARD_LED_RGB       1
#define BOARD_BUTTON_GPIO   39
#define BOARD_LINK_FTDI     1
#else
#error "Unknown ESP32 board: set BLUETEETH_ESP32_BOARD (main/boards.h)"
#endif

// The link's line speed. 115200 for every board for now: the service opens
// serial nodes at it, and the ATOM U's USB-serial path garbles anything faster
// (tested 2026-12-16 at 460800 and 921600: bits flipped both ways; esptool
// can't flash it faster either). With an FTDI chip each frame is padded to
// a full USB packet so it goes at once (serial_link.c), which at 115200 costs
// ~5.4 ms of line time a frame: plenty for a few controllers.
#define BOARD_LINK_BAUD 115200

#endif
