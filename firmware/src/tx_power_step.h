/*
 * Bluetooth transmit power steps (protocol/tunnel.md §13 key 0x03): the
 * ESP32's levels, -12 to +9 dBm, 3 dB apart (esp_power_level_t). Pure, so
 * the host tests cover it (tests/test_tx_power.c).
 */
#ifndef BLUETEETH_TX_POWER_STEP_H
#define BLUETEETH_TX_POWER_STEP_H

#include <stdint.h>

enum {
    TX_POWER_DEFAULT = 3, // dBm, the ESP32's own default
    TX_POWER_MIN     = -12,
    TX_POWER_MAX     = 9,
    TX_POWER_STEP    = 3,
};

// The step nearest `dbm`, clamped to TX_POWER_MIN..TX_POWER_MAX.
static inline int8_t tx_power_step(int dbm)
{
    int clamped = dbm < TX_POWER_MIN ? TX_POWER_MIN : dbm > TX_POWER_MAX ? TX_POWER_MAX : dbm;
    int below   = TX_POWER_MIN + (clamped - TX_POWER_MIN) / TX_POWER_STEP * TX_POWER_STEP;
    return (int8_t)(clamped - below >= 2 ? below + TX_POWER_STEP : below);
}

// The radio's level index for a step: 0 for -12 dBm up to 7 for +9 dBm.
static inline int tx_power_level(int8_t step)
{
    return (step - TX_POWER_MIN) / TX_POWER_STEP;
}

#endif
