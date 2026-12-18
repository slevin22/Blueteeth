// Windows stand-in for the Pico SDK's pico/time.h: the calls the shared
// sources use, on the performance counter (microseconds since the first call).
#ifndef BLUETEETH_PC_PICO_TIME_H
#define BLUETEETH_PC_PICO_TIME_H

#include <stdint.h>

#include <Windows.h>

static inline uint64_t time_us_64(void)
{
    static LARGE_INTEGER frequency;
    static LARGE_INTEGER origin;
    LARGE_INTEGER        now;
    if (frequency.QuadPart == 0) {
        QueryPerformanceFrequency(&frequency);
        QueryPerformanceCounter(&origin);
    }
    QueryPerformanceCounter(&now);
    return (uint64_t)((now.QuadPart - origin.QuadPart) * 1000000 / frequency.QuadPart);
}

static inline uint32_t time_us_32(void)
{
    return (uint32_t)time_us_64(); // wraps every 71.6 minutes, as on the Pico
}

#endif
