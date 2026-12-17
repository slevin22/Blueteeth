// ESP32 stand-in for the Pico SDK's pico/rand.h, on the ESP32's hardware
// random number generator (seeded by the radio's noise once Wi-Fi or
// Bluetooth is running, which it is for every use here).
#ifndef BLUETEETH_ESP32_PICO_RAND_H
#define BLUETEETH_ESP32_PICO_RAND_H

#include <stdint.h>

#include "esp_random.h"

typedef struct {
    uint64_t r[2];
} rng_128_t;

static inline uint32_t get_rand_32(void)
{
    return esp_random();
}

static inline uint64_t get_rand_64(void)
{
    return ((uint64_t)esp_random() << 32) | esp_random();
}

static inline void get_rand_128(rng_128_t *out)
{
    esp_fill_random(out, sizeof *out);
}

#endif
