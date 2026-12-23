// The PC node's stand-in for the Pico SDK's pico/unique_id.h. The PC node's serial is "5043" ("PC" in hex) then its
// adapter's own address (16 hex digits, like a Pico's): made once and stored (pc_main.c), so it stays the same after
// the shared address is applied, and never starts with "RC" (computers use that).
#ifndef BLUETEETH_PC_PICO_UNIQUE_ID_H
#define BLUETEETH_PC_PICO_UNIQUE_ID_H

#include <stddef.h>
#include <stdint.h>

#define PICO_UNIQUE_BOARD_ID_SIZE_BYTES 8

typedef struct {
    uint8_t id[PICO_UNIQUE_BOARD_ID_SIZE_BYTES];
} pico_unique_board_id_t;

void pico_get_unique_board_id(pico_unique_board_id_t *id);
void pico_get_unique_board_id_string(char *out, unsigned length);

#endif
