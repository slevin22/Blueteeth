// The Blueteeth tunnel over the console UART (protocol/tunnel.md §2-3): the
// service opens the board's COM port as a node (BLUETEETH_SERIAL_NODES), so
// the window can give it Wi-Fi. Frames and console text share the port:
// readers on both sides skip what isn't theirs.

#ifndef BLUETEETH_ESP32_SERIAL_LINK_H
#define BLUETEETH_ESP32_SERIAL_LINK_H

#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Message types used here (protocol/tunnel.md §4, §8).
enum {
    LINK_HELLO            = 0x01,
    LINK_SYNC             = 0x02,
    LINK_PING             = 0x20,
    LINK_PONG             = 0x21,
    LINK_LOG              = 0x22,
    LINK_NODE_BOARD       = 0x25,
    LINK_WIFI_SETUP       = 0x72,
    LINK_WIFI_SETUP_DONE  = 0x73,
    LINK_WIFI_STATUS      = 0x74,
    LINK_WIFI_SCAN        = 0x75,
    LINK_WIFI_SCAN_RESULT = 0x76,
    LINK_MAX_PAYLOAD      = 2048,
    LINK_MAX_LOG          = 200,
};

// Called for each whole frame, on the thread that feeds link_on_byte.
typedef void (*link_frame_fn)(uint8_t kind, const uint8_t *payload, uint16_t length);

void link_init(link_frame_fn on_frame);

// Feeds one byte from the console UART. Returns false if it isn't part of
// a frame (or a possible start of one), so it's console input.
bool link_on_byte(uint8_t byte);

// Whether the service is talking to us: set by the first whole frame,
// cleared by link_stop (a console line typed: the service has gone).
bool link_up(void);
void link_stop(void);

// Sends a frame. Safe from any task.
void link_send(uint8_t kind, const uint8_t *payload, uint16_t length);

// printf for the test: plain text on the console, or LOG frames (one per
// line, info level) while the service is talking to us.
int say(const char *format, ...) __attribute__((format(printf, 1, 2)));

// For esp_log_set_vprintf: ESP-IDF's own logs, sent at debug level while
// the link is up.
int link_vprintf(const char *format, va_list args);

uint32_t link_now_us(void);

#endif
