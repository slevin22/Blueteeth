/*
 * Stand-in for the Pico SDK's header. The tests provide the clock.
 */

#ifndef TEST_STUB_PICO_TIME_H
#define TEST_STUB_PICO_TIME_H

#include <stdint.h>

typedef uint64_t absolute_time_t;

uint32_t        time_us_32(void);
absolute_time_t get_absolute_time(void);
uint32_t        to_ms_since_boot(absolute_time_t time);

#endif
