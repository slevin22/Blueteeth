/*
 * Reading the Pico's BOOTSEL button. See bootsel.h.
 */

#include "bootsel.h"

#include <stdint.h>

#include "hardware/gpio.h"
#include "hardware/structs/ioqspi.h"
#include "hardware/structs/sio.h"
#include "hardware/sync.h"
#include "pico.h"
#if BLUETEETH_OTA
#include "ota.h"
#endif

// The QSPI chip select is io_qspi pin 1 on the RP2040 and the RP2350.
enum { BOOTSEL_CS_PIN_INDEX = 1 };

#if PICO_RP2040
#define BOOTSEL_CS_BIT (1u << 1)
#else
#define BOOTSEL_CS_BIT SIO_GPIO_HI_IN_QSPI_CSN_BITS
#endif

// The Pico SDK's get_bootsel_button (pico-examples picoboard/button): lets
// the chip select float, reads it (the button pulls it low), and gives it
// back to the flash. Runs from RAM with interrupts off, since nothing may
// run from flash meanwhile. Core 1 isn't used by this firmware.
static bool __no_inline_not_in_flash_func(bootsel_pico_read)(void)
{
    uint32_t flags = save_and_disable_interrupts();
    hw_write_masked(&ioqspi_hw->io[BOOTSEL_CS_PIN_INDEX].ctrl,
                    GPIO_OVERRIDE_LOW << IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_LSB,
                    IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_BITS);
    for (volatile int i = 0; i < 1000; ++i) {
        // the pin settles
    }
    bool pressed = (sio_hw->gpio_hi_in & BOOTSEL_CS_BIT) == 0;
    hw_write_masked(&ioqspi_hw->io[BOOTSEL_CS_PIN_INDEX].ctrl,
                    GPIO_OVERRIDE_NORMAL << IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_LSB,
                    IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_BITS);
    restore_interrupts(flags);
    return pressed;
}

bool bootsel_read(bool *pressed)
{
#if BLUETEETH_OTA
    if (ota_busy()) {
        return false;
    }
#endif
    *pressed = bootsel_pico_read();
    return true;
}
