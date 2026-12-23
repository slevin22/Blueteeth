/*
 * Stand-in for the Pico SDK's header.
 */

#ifndef TEST_STUB_PICO_RAND_H
#define TEST_STUB_PICO_RAND_H

#include <stdint.h>

typedef struct {
    uint64_t r[2];
} rng_128_t;

void get_rand_128(rng_128_t *out);

#endif
