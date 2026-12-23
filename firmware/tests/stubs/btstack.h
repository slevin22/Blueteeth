/*
 * Stand-in for BTstack's header: the few calls the modules tested without
 * BTstack make. The tests provide them.
 */

#ifndef TEST_STUB_BTSTACK_H
#define TEST_STUB_BTSTACK_H

#include <stdint.h>

typedef struct btstack_timer_source {
    void (*process)(struct btstack_timer_source *timer);
} btstack_timer_source_t;

uint32_t btstack_run_loop_get_time_ms(void);
void     btstack_run_loop_set_timer(btstack_timer_source_t *timer, uint32_t timeout_ms);
void     btstack_run_loop_set_timer_handler(btstack_timer_source_t *timer,
                                            void (*process)(btstack_timer_source_t *timer));
void     btstack_run_loop_add_timer(btstack_timer_source_t *timer);
int      btstack_run_loop_remove_timer(btstack_timer_source_t *timer);

#endif
