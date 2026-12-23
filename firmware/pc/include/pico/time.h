// The PC node's stand-in for the Pico SDK's pico/time.h: the calls the shared
// sources use, on the system's steady clock (microseconds since the first call).
#ifndef BLUETEETH_PC_PICO_TIME_H
#define BLUETEETH_PC_PICO_TIME_H

#include <stdint.h>

#ifdef _WIN32
#include <Windows.h>
#else
#include <time.h>
#endif

#ifdef _WIN32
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
#else
static inline uint64_t time_us_64(void)
{
    static struct timespec origin;
    struct timespec        now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    if (origin.tv_sec == 0) {
        origin = now;
    }
    return (uint64_t)((int64_t)(now.tv_sec - origin.tv_sec) * 1000000 + (now.tv_nsec - origin.tv_nsec) / 1000);
}
#endif

static inline uint32_t time_us_32(void)
{
    return (uint32_t)time_us_64(); // wraps every 71.6 minutes, as on the Pico
}

#endif
