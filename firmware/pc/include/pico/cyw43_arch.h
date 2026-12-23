// The PC node's stand-in for the Pico SDK's pico/cyw43_arch.h: the one call the
// shared identity code makes. The PC node's "factory" address is its USB
// adapter's own (identity.c adds 1 to what this returns, as it does for the
// Pico's Wi-Fi address).
#ifndef BLUETEETH_PC_PICO_CYW43_ARCH_H
#define BLUETEETH_PC_PICO_CYW43_ARCH_H

#include <stdint.h>

void cyw43_hal_get_mac(int interface_index, uint8_t mac[6]);

#endif
