// ESP32 stand-in for the Pico SDK's pico/time.h: the calls the shared
// sources use, on esp_timer (microseconds since boot).
#ifndef BLUETEETH_ESP32_PICO_TIME_H
#define BLUETEETH_ESP32_PICO_TIME_H

#include <stdint.h>

#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

typedef uint64_t absolute_time_t;

static inline uint32_t time_us_32(void)
{
    return (uint32_t)esp_timer_get_time(); // wraps every 71.6 minutes, as on the Pico
}

static inline uint64_t time_us_64(void)
{
    return (uint64_t)esp_timer_get_time();
}

static inline absolute_time_t get_absolute_time(void)
{
    return (absolute_time_t)esp_timer_get_time();
}

static inline uint32_t to_ms_since_boot(absolute_time_t t)
{
    return (uint32_t)(t / 1000);
}

static inline absolute_time_t make_timeout_time_ms(uint32_t ms)
{
    return get_absolute_time() + (uint64_t)ms * 1000;
}

static inline void sleep_ms(uint32_t ms)
{
    vTaskDelay(pdMS_TO_TICKS(ms));
}

#endif
