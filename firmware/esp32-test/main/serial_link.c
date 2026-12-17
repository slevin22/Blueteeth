// The Blueteeth tunnel over the console UART: see serial_link.h.

#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#include "driver/uart.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "sdkconfig.h"

#include "serial_link.h"

enum {
    LINK_HEADER = 12,
    LINK_CRC    = 2,
    LINK_FRAME  = LINK_HEADER + LINK_MAX_PAYLOAD + LINK_CRC,
    LOG_INFO    = 3,
    LOG_DEBUG   = 4,
    // A frame arrives in one burst; a part-frame stalled this long is
    // abandoned (the sender stopped mid-frame), so it can't swallow what
    // comes next, such as typed commands.
    LINK_STALL_US = 200000,
};

static link_frame_fn     link_handler;
static SemaphoreHandle_t link_lock; // the UART and the seq
static uint16_t          link_seq;
static volatile bool     link_active;
static uint8_t           link_rx[LINK_FRAME];
static size_t            link_rx_length;
static uint32_t          link_rx_last; // when the last byte of a part-frame came
static uint8_t           link_tx[LINK_FRAME];

// CRC-16/CCITT-FALSE (protocol/tunnel.md §2.3).
static uint16_t link_crc(const uint8_t *data, size_t length)
{
    uint16_t crc = 0xFFFF;
    for (size_t i = 0; i < length; i++) {
        crc ^= (uint16_t)data[i] << 8;
        for (int bit = 0; bit < 8; bit++) {
            crc = (crc & 0x8000) ? (uint16_t)((crc << 1) ^ 0x1021) : (uint16_t)(crc << 1);
        }
    }
    return crc;
}

uint32_t link_now_us(void)
{
    return (uint32_t)esp_timer_get_time(); // wraps, like the Pico's time_us_32
}

void link_init(link_frame_fn on_frame)
{
    link_handler = on_frame;
    link_lock    = xSemaphoreCreateMutex();
}

bool link_up(void)
{
    return link_active;
}

void link_stop(void)
{
    link_active = false;
}

void link_send(uint8_t kind, const uint8_t *payload, uint16_t length)
{
    if (length > LINK_MAX_PAYLOAD || link_lock == NULL) {
        return;
    }
    xSemaphoreTake(link_lock, portMAX_DELAY);
    uint8_t *f   = link_tx;
    uint32_t now = link_now_us();
    f[0]         = 'R';
    f[1]         = 'M';
    f[2]         = kind;
    f[3]         = 0;
    f[4]         = (uint8_t)link_seq;
    f[5]         = (uint8_t)(link_seq >> 8);
    f[6]         = (uint8_t)length;
    f[7]         = (uint8_t)(length >> 8);
    for (int i = 0; i < 4; i++) {
        f[8 + i] = (uint8_t)(now >> (8 * i));
    }
    if (length > 0) {
        memcpy(f + LINK_HEADER, payload, length);
    }
    uint16_t crc               = link_crc(f, LINK_HEADER + length);
    f[LINK_HEADER + length]     = (uint8_t)crc;
    f[LINK_HEADER + length + 1] = (uint8_t)(crc >> 8);
    // One write, so a frame is never split by other output (the UART
    // driver serialises writers).
    uart_write_bytes(CONFIG_ESP_CONSOLE_UART_NUM, f, LINK_HEADER + length + LINK_CRC);
    link_seq++;
    xSemaphoreGive(link_lock);
}

// Drops the first byte and anything before the next possible magic.
static void link_resync(void)
{
    size_t start = 1;
    while (start < link_rx_length && link_rx[start] != 'R') {
        start++;
    }
    memmove(link_rx, link_rx + start, link_rx_length - start);
    link_rx_length -= start;
}

bool link_on_byte(uint8_t byte)
{
    uint32_t now = link_now_us();
    if (link_rx_length > 0 && now - link_rx_last > LINK_STALL_US) {
        memset(link_rx, 0, link_rx_length);
        link_rx_length = 0;
    }
    link_rx_last = now;
    if (link_rx_length == 0 && byte != 'R') {
        return false;
    }
    link_rx[link_rx_length++] = byte;
    for (;;) {
        if (link_rx_length == 0) {
            return true;
        }
        if (link_rx_length >= 2 && link_rx[1] != 'M') {
            link_resync();
            continue;
        }
        if (link_rx_length < LINK_HEADER) {
            return true;
        }
        uint16_t length = (uint16_t)(link_rx[6] | (link_rx[7] << 8));
        if (length > LINK_MAX_PAYLOAD) {
            link_resync();
            continue;
        }
        size_t whole = LINK_HEADER + length + LINK_CRC;
        if (link_rx_length < whole) {
            return true;
        }
        uint16_t crc = (uint16_t)(link_rx[whole - 2] | (link_rx[whole - 1] << 8));
        if (crc != link_crc(link_rx, LINK_HEADER + length)) {
            link_resync();
            continue;
        }
        link_active = true;
        if (link_handler != NULL) {
            link_handler(link_rx[2], link_rx + LINK_HEADER, length);
        }
        // It may have held a Wi-Fi password.
        memset(link_rx, 0, whole);
        link_rx_length = 0;
        return true;
    }
}

// Sends text as LOG frames, a line each.
static void link_log(uint8_t level, const char *text)
{
    uint8_t payload[1 + LINK_MAX_LOG];
    payload[0] = level;
    while (*text != '\0') {
        size_t line = strcspn(text, "\r\n");
        size_t take = line > LINK_MAX_LOG ? LINK_MAX_LOG : line;
        if (take > 0) {
            memcpy(payload + 1, text, take);
            link_send(LINK_LOG, payload, (uint16_t)(1 + take));
        }
        text += take;
        while (*text == '\r' || *text == '\n') {
            text++;
        }
    }
}

int say(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    int written;
    if (!link_active) {
        written = vprintf(format, args);
    } else {
        char text[400];
        written = vsnprintf(text, sizeof text, format, args);
        link_log(LOG_INFO, text);
    }
    va_end(args);
    return written;
}

int link_vprintf(const char *format, va_list args)
{
    if (!link_active) {
        return vprintf(format, args);
    }
    char text[256];
    int  written = vsnprintf(text, sizeof text, format, args);
    link_log(LOG_DEBUG, text);
    return written;
}
