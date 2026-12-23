/*
 * Stand-in for BTstack's header: the few calls the modules tested without
 * BTstack make. The tests provide them.
 */

#ifndef TEST_STUB_BTSTACK_H
#define TEST_STUB_BTSTACK_H

#include <stdint.h>

uint32_t btstack_run_loop_get_time_ms(void);

#endif
