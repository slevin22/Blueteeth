/*
 * The big lock (docs/esp32.md, "Threading"). On the Pico, BTstack, lwIP and
 * the radio driver all run on one loop, and the shared code relies on that:
 * a lwIP callback may call BTstack, and BTstack code calls lwIP's raw API.
 * Here BTstack's run loop takes lwIP's core lock for each pass and lets go
 * while it waits (the build patches btstack_run_loop_freertos.c to call
 * these), and lwIP's own thread holds the same lock while it runs its
 * callbacks. So the two never run at once, and neither needs more locking.
 */

#include "lwip/tcpip.h"

void blueteeth_big_lock(void);
void blueteeth_big_unlock(void);

void blueteeth_big_lock(void)
{
    LOCK_TCPIP_CORE();
}

void blueteeth_big_unlock(void)
{
    UNLOCK_TCPIP_CORE();
}
