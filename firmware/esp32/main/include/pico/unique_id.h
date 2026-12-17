// ESP32 stand-in for the Pico SDK's pico/unique_id.h. The node's serial is
// E532 then the chip's factory MAC (16 hex digits, like a Pico's): unique,
// stable across flashing, and plainly an ESP32 in the window.
#ifndef BLUETEETH_ESP32_PICO_UNIQUE_ID_H
#define BLUETEETH_ESP32_PICO_UNIQUE_ID_H

#include <stddef.h>
#include <stdint.h>

#define PICO_UNIQUE_BOARD_ID_SIZE_BYTES 8

typedef struct {
    uint8_t id[PICO_UNIQUE_BOARD_ID_SIZE_BYTES];
} pico_unique_board_id_t;

void pico_get_unique_board_id(pico_unique_board_id_t *id);
void pico_get_unique_board_id_string(char *out, unsigned length);

#endif
