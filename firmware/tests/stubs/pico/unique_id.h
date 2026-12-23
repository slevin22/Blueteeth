/*
 * Stand-in for the Pico SDK's header.
 */

#ifndef TEST_STUB_PICO_UNIQUE_ID_H
#define TEST_STUB_PICO_UNIQUE_ID_H

enum { PICO_UNIQUE_BOARD_ID_SIZE_BYTES = 8 };

void pico_get_unique_board_id_string(char *out, unsigned length);

#endif
