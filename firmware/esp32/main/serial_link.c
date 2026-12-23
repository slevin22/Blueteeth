/*
 * The ESP32 node's link to the PC: usb_link.h over the console UART, which
 * reaches the PC through the board's USB-serial chip (docs/esp32.md).
 *
 * One UART carries three things:
 *   - tunnel frames both ways (protocol/tunnel.md §2-3);
 *   - the console: typed lines in, which never look like a frame;
 *   - the node's printouts: plain text while no service is connected, else
 *     LOG frames, a line each (the service puts them in its log).
 *
 * Bytes are read by a task and handed to the BTstack run loop, where frames
 * go to tunnel_node_on_frame as on the Pico. stdout is replaced by a stream
 * that queues whole lines for the run loop, from any task.
 *
 * FTDI chips hold data for the PC until 62 bytes are waiting or 16 ms pass
 * (the "latency timer"). An input report is ~35 bytes, so each frame is
 * padded to a multiple of 62 bytes on boards with an FTDI chip: the chip
 * sends at once, with no driver setting. The PC's reader skips the padding
 * as it skips any bytes between frames.
 */

#include "usb_link.h"

#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "boards.h"
#include "btstack.h"
#include "btstack_stdin.h"
#include "driver/uart.h"
#include "esp_heap_caps.h"
#include "esp_log.h"
#include "esp_rom_sys.h"
#include "esp_system.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "pico/time.h"
#include "report_log.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    LINK_UART       = UART_NUM_0,
    LINK_RX_BUFFER  = 4096,
    LINK_TX_BUFFER  = 16384,
    LINK_READ_CHUNK = 256,
    LINK_PRESENT_MS = 3000,   // the service sent a frame this recently
    LINK_STALL_US   = 200000, // a part-frame stalled this long is dropped
    LINK_FTDI_BLOCK = 62,     // an FTDI chip's packet payload
    LINK_LINE_QUEUE      = 1536,   // printouts waiting for the run loop
    LINK_LINE_MAX        = 200,    // a LOG frame's text (tunnel_msg.h)
};

// =============================================================================
// State
// =============================================================================

static bool     link_active;     // the service has sent a frame
static bool     link_ignored;    // console `usb ignore`
static uint32_t link_last_frame_ms;
static uint32_t link_bytes_in;
static uint32_t link_bytes_out;
static uint32_t link_junk;

// The byte reader task hands chunks to the run loop.
static StreamBufferHandle_t                    link_rx_stream;
static btstack_context_callback_registration_t link_rx_callback;
static volatile bool                           link_rx_pending;

// A possible frame being collected (bytes starting with 'R').
static uint8_t  link_candidate[TUNNEL_MAX_FRAME];
static size_t   link_candidate_length;
static uint32_t link_candidate_last_us;

static void (*link_console)(char c);

static const uint8_t link_padding[LINK_FTDI_BLOCK]; // zeros

// Printouts: whole lines, queued for the run loop.
static SemaphoreHandle_t                       line_lock;
static char                                    line_queue[LINK_LINE_QUEUE];
static size_t                                  line_queue_used;
static btstack_context_callback_registration_t line_callback;
static volatile bool                           line_pending;
static char                                    line_partial[LINK_LINE_MAX + 1];
static size_t                                  line_partial_length;

// =============================================================================
// Frames in
// =============================================================================

// A whole frame, its CRC checked (protocol/tunnel.md §2).
static void link_take_frame(const uint8_t *bytes, size_t length)
{
    if (link_ignored) {
        return;
    }
    tunnel_frame_t frame = {
        .type      = bytes[2],
        .flags     = bytes[3],
        .seq       = (uint16_t)(bytes[4] | bytes[5] << 8),
        .length    = (uint16_t)(bytes[6] | bytes[7] << 8),
        .timestamp = (uint32_t)bytes[8] | (uint32_t)bytes[9] << 8 | (uint32_t)bytes[10] << 16 |
                     (uint32_t)bytes[11] << 24,
        .payload   = length > TUNNEL_OVERHEAD ? &bytes[TUNNEL_HEADER_LEN] : NULL,
    };
    link_active        = true;
    link_last_frame_ms = to_ms_since_boot(get_absolute_time());
    tunnel_node_on_frame(&frame);
}

// Drops the first byte and anything up to the next possible magic.
static void link_resync(void)
{
    size_t start = 1;
    while (start < link_candidate_length && link_candidate[start] != TUNNEL_MAGIC_0) {
        start++;
    }
    link_junk += (uint32_t)start;
    memmove(link_candidate, link_candidate + start, link_candidate_length - start);
    link_candidate_length -= start;
}

// One byte from the PC: part of a frame, or console input.
static void link_on_byte(uint8_t byte)
{
    uint32_t now = time_us_32();
    if (link_candidate_length > 0 && now - link_candidate_last_us > LINK_STALL_US) {
        link_junk += (uint32_t)link_candidate_length; // the sender stopped mid-frame
        memset(link_candidate, 0, link_candidate_length);
        link_candidate_length = 0;
    }
    link_candidate_last_us = now;
    if (link_candidate_length == 0 && byte != TUNNEL_MAGIC_0) {
        if (link_console != NULL && !link_active) {
            link_console((char)byte); // typing: never while the service talks
        } else {
            link_junk++;
        }
        return;
    }
    link_candidate[link_candidate_length++] = byte;
    while (link_candidate_length > 0) {
        if (link_candidate_length >= 2 && link_candidate[1] != TUNNEL_MAGIC_1) {
            link_resync();
            continue;
        }
        if (link_candidate_length < TUNNEL_HEADER_LEN) {
            return;
        }
        size_t length = (size_t)link_candidate[6] | ((size_t)link_candidate[7] << 8);
        if (length > TUNNEL_MAX_PAYLOAD) {
            link_resync();
            continue;
        }
        size_t whole = TUNNEL_OVERHEAD + length;
        if (link_candidate_length < whole) {
            return;
        }
        uint16_t crc = (uint16_t)(link_candidate[whole - 2] | (link_candidate[whole - 1] << 8));
        if (crc != tunnel_crc16(link_candidate, whole - TUNNEL_CRC_LEN)) {
            link_resync();
            continue;
        }
        link_take_frame(link_candidate, whole);
        // It may have held a Wi-Fi password or a key.
        memset(link_candidate, 0, whole);
        link_candidate_length = 0;
    }
}

// On the run loop: everything the reader task has collected.
static void link_on_rx(void *context)
{
    (void)context;
    link_rx_pending = false;
    uint8_t chunk[LINK_READ_CHUNK];
    size_t  count;
    while ((count = xStreamBufferReceive(link_rx_stream, chunk, sizeof chunk, 0)) > 0) {
        link_bytes_in += (uint32_t)count;
        for (size_t i = 0; i < count; i++) {
            link_on_byte(chunk[i]);
        }
    }
    memset(chunk, 0, sizeof chunk);
}

static void link_rx_task(void *arg)
{
    (void)arg;
    uint8_t chunk[LINK_READ_CHUNK];
    for (;;) {
        int count = uart_read_bytes(LINK_UART, chunk, 1, portMAX_DELAY);
        if (count <= 0) {
            continue;
        }
        size_t more = 0;
        uart_get_buffered_data_len(LINK_UART, &more);
        if (more > sizeof chunk - 1) {
            more = sizeof chunk - 1;
        }
        if (more > 0) {
            count += uart_read_bytes(LINK_UART, chunk + 1, more, 0);
        }
        xStreamBufferSend(link_rx_stream, chunk, (size_t)count, portMAX_DELAY);
        if (!link_rx_pending) {
            link_rx_pending           = true;
            link_rx_callback.callback = link_on_rx;
            btstack_run_loop_execute_on_main_thread(&link_rx_callback);
        }
    }
}

// =============================================================================
// Printouts out
// =============================================================================

static void line_write_raw(const char *text, size_t length)
{
    uart_write_bytes(LINK_UART, text, length);
}

// Report bytes, on the run loop: straight to the UART for a person at the
// console, and dropped while the service talks. Not through stdout, whose
// lines become LOG frames and end up in the service's log.
void report_log_to_screen(const char *line)
{
    if (!usb_link_service_present()) {
        line_write_raw(line, strlen(line));
        line_write_raw("\r\n", 2);
    }
}

// On the run loop: queued lines go out as LOG frames, or as text.
static void line_on_pending(void *context)
{
    (void)context;
    static char lines[LINK_LINE_QUEUE];
    xSemaphoreTake(line_lock, portMAX_DELAY);
    size_t used = line_queue_used;
    memcpy(lines, line_queue, used);
    line_queue_used = 0;
    line_pending    = false;
    xSemaphoreGive(line_lock);

    size_t at = 0;
    while (at < used) {
        size_t length = strnlen(&lines[at], used - at);
        if (usb_link_service_present()) {
            // The console's prompt ends up at the start of the next line;
            // the service's log doesn't want it.
            const char *text = &lines[at];
            size_t      shown = length;
            while (shown >= 2 && text[0] == '>' && text[1] == ' ') {
                text += 2;
                shown -= 2;
            }
            if (shown == 0) {
                at += length + 1;
                continue;
            }
            uint8_t      payload[3 + LINK_LINE_MAX];
            tunnel_log_t log = {.level = TUNNEL_LOG_INFO, .length = (uint16_t)shown, .text = text};
            size_t       size = tunnel_log_encode(&log, payload, sizeof payload);
            if (size > 0) {
                tunnel_node_send_message(TUNNEL_TYPE_LOG, payload, size);
            }
        } else {
            line_write_raw(&lines[at], length);
            line_write_raw("\r\n", 2);
        }
        at += length + 1;
    }
}

// A whole line (no newline), from any task. Before the run loop exists
// (usb_link_start), straight out as text.
static volatile bool line_loop_ready;

static void line_queue_add(const char *text, size_t length)
{
    if (!line_loop_ready) {
        line_write_raw(text, length);
        line_write_raw("\r\n", 2);
        return;
    }
    xSemaphoreTake(line_lock, portMAX_DELAY);
    if (line_queue_used + length + 1 <= sizeof line_queue) {
        memcpy(&line_queue[line_queue_used], text, length);
        line_queue[line_queue_used + length] = '\0';
        line_queue_used += length + 1;
    } // else dropped: the run loop is stuck, and the queue is full
    bool post    = !line_pending;
    line_pending = true;
    xSemaphoreGive(line_lock);
    if (post) {
        line_callback.callback = line_on_pending;
        btstack_run_loop_execute_on_main_thread(&line_callback);
    }
}

// The stream stdout is replaced by, for ESP-IDF's logs from any task.
static FILE *link_out;

// ESP-IDF's logs: through the line queue whichever task writes them. Tasks
// started before usb_link_init keep the UART as their own stdout, and a line
// written there straight would land in the middle of a frame.
static int link_log_vprintf(const char *format, va_list args)
{
    return vfprintf(link_out, format, args);
}

// The ROM's own printf (esp_rom_printf, early logs) writes to the UART
// directly; once frames flow it's dropped for the same reason. A panic's
// report doesn't use it.
static void link_rom_putc(char c)
{
    (void)c;
}

// stdout's writer. newlib holds the stream's lock for each call, so the
// partial line needs none of its own. Lines are split at '\n'; one longer
// than LINK_LINE_MAX is cut there.
static int line_on_write(void *cookie, const char *data, int size)
{
    (void)cookie;
    for (int i = 0; i < size; i++) {
        char c = data[i];
        if (c == '\r') {
            continue;
        }
        if (c == '\n' || line_partial_length == LINK_LINE_MAX) {
            line_queue_add(line_partial, line_partial_length);
            line_partial_length = 0;
            if (c == '\n') {
                continue;
            }
        }
        line_partial[line_partial_length++] = c;
    }
    return size;
}

// =============================================================================
// btstack_stdin.h: the console reads typed characters from here
// =============================================================================

void btstack_stdin_setup(void (*handler)(char c))
{
    link_console = handler;
}

void btstack_stdin_reset(void)
{
    link_console = NULL;
}

// =============================================================================
// Public API (usb_link.h)
// =============================================================================

void usb_link_init(void)
{
    uart_config_t config = {
        .baud_rate  = BOARD_LINK_BAUD,
        .data_bits  = UART_DATA_8_BITS,
        .parity     = UART_PARITY_DISABLE,
        .stop_bits  = UART_STOP_BITS_1,
        .flow_ctrl  = UART_HW_FLOWCTRL_DISABLE,
        .source_clk = UART_SCLK_DEFAULT,
    };
    fflush(stdout);
    uart_driver_install(LINK_UART, LINK_RX_BUFFER, LINK_TX_BUFFER, 0, NULL, 0);
    uart_param_config(LINK_UART, &config);
    link_rx_stream = xStreamBufferCreate(LINK_RX_BUFFER, 1);
    line_lock      = xSemaphoreCreateMutex();

    // stdout (and ESP-IDF's logs) through the line queue, for every task
    // created from now on, and this one.
    FILE *out = fwopen(NULL, line_on_write);
    if (out != NULL) {
        setvbuf(out, NULL, _IONBF, 0);
        _GLOBAL_REENT->_stdout = out;
        stdout                 = out;
        _GLOBAL_REENT->_stderr = out;
        stderr                 = out;
        link_out               = out;
        esp_log_set_vprintf(link_log_vprintf);
    }
}

void usb_link_wait_for_console(uint32_t timeout_ms)
{
    (void)timeout_ms; // the UART is always there
}

void usb_link_start(void)
{
    line_loop_ready = true;
    esp_rom_install_channel_putc(1, link_rom_putc);
    xTaskCreate(link_rx_task, "link_rx", 3072, NULL, tskIDLE_PRIORITY + 5, NULL);
}

void usb_link_set_ignored(bool ignored)
{
    link_ignored = ignored;
    if (ignored) {
        link_active = false;
    }
}

bool usb_link_service_present(void)
{
    if (link_ignored || !link_active) {
        return false;
    }
    if (to_ms_since_boot(get_absolute_time()) - link_last_frame_ms >= LINK_PRESENT_MS) {
        link_active = false; // gone: the console takes typing again
        return false;
    }
    return true;
}

bool usb_link_send(const uint8_t *frame, size_t length)
{
    if (link_ignored || !link_active || length > TUNNEL_MAX_FRAME) {
        return false;
    }
    size_t total = length;
    if (BOARD_LINK_FTDI) {
        total = (length + LINK_FTDI_BLOCK - 1) / LINK_FTDI_BLOCK * LINK_FTDI_BLOCK;
    }
    // Padding after the frame: the PC's reader skips it.
    int written = uart_write_bytes(LINK_UART, frame, length);
    if (written == (int)length && total > length) {
        written += uart_write_bytes(LINK_UART, link_padding, total - length);
    }
    if (written > 0) {
        link_bytes_out += (uint32_t)written;
    }
    return written == (int)total;
}

void usb_link_print_status(void)
{
    printf("[usb] serial link at %u baud%s, %s; %lu bytes in, %lu out, %lu junk bytes skipped\n",
           (unsigned)BOARD_LINK_BAUD, BOARD_LINK_FTDI ? " (FTDI: frames padded)" : "",
           link_active ? "service talking" : "waiting for the service",
           (unsigned long)link_bytes_in, (unsigned long)link_bytes_out,
           (unsigned long)link_junk);
    printf("[mem] %lu bytes free, %lu at the lowest, largest block %lu\n",
           (unsigned long)esp_get_free_heap_size(), (unsigned long)esp_get_minimum_free_heap_size(),
           (unsigned long)heap_caps_get_largest_free_block(MALLOC_CAP_8BIT));
    tunnel_node_print_status();
}
