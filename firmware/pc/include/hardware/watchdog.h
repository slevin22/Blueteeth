// The PC node's stand-in for the Pico SDK's hardware/watchdog.h: the console's
// `reboot`. A PC node has no watchdog; it ends cleanly and is started again.
#ifndef BLUETEETH_PC_HARDWARE_WATCHDOG_H
#define BLUETEETH_PC_HARDWARE_WATCHDOG_H

#include <stdint.h>

void watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t delay_ms);

#endif
