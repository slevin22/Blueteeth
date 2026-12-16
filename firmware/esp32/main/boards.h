/*
 * ESP32 boards Roam BT builds for (docs/esp32.md). One is chosen at build
 * time with -DROAMBT_ESP32_BOARD=<name> (../CMakeLists.txt). Every board
 * here is an original ESP32 (Bluetooth Classic) with 4 MB of flash or more.
 */

#ifndef ROAMBT_ESP32_BOARDS_H
#define ROAMBT_ESP32_BOARDS_H

#if defined(ROAMBT_ESP32_BOARD_ATOM_U)
// M5Stack ATOM U: ESP32-PICO-D4, 4 MB, FTDI FT232R on a USB-A plug, one
// SK6812 RGB LED under the button, the button on GPIO 39 (pulled up on the
// board; reads low when pressed).
#define BOARD_LED_GPIO      27
#define BOARD_LED_RGB       1
#define BOARD_BUTTON_GPIO   39
#define BOARD_LINK_FTDI     1
#else
#error "Unknown ESP32 board: set ROAMBT_ESP32_BOARD (main/boards.h)"
#endif

// The link's line speed once the node runs (the bootloader and boot ROM use
// 115200). The service opens serial nodes at this speed.
#define BOARD_LINK_BAUD 921600

#endif
