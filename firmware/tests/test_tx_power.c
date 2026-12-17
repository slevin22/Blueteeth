// tx_power_step.h: the nearest ESP32 step, clamped.
#include "test_harness.h"
#include "tx_power_step.h"

int main(void)
{
    // Every step is itself, with its level 0-7.
    for (int dbm = TX_POWER_MIN, level = 0; dbm <= TX_POWER_MAX; dbm += TX_POWER_STEP, level++) {
        CHECK(tx_power_step(dbm) == dbm);
        CHECK(tx_power_level((int8_t)dbm) == level);
    }
    // Between steps: the nearer one.
    CHECK(tx_power_step(4) == 3);
    CHECK(tx_power_step(5) == 6);
    CHECK(tx_power_step(-1) == 0);
    CHECK(tx_power_step(-2) == -3);
    CHECK(tx_power_step(-10) == -9);
    CHECK(tx_power_step(-11) == -12);
    // Outside the range: the nearest end.
    CHECK(tx_power_step(20) == 9);
    CHECK(tx_power_step(10) == 9);
    CHECK(tx_power_step(-30) == -12);
    CHECK(tx_power_step(-128) == -12);
    CHECK(tx_power_step(127) == 9);
    return test_harness_summary();
}
