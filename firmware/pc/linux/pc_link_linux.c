/*
 * The PC node's link to the service, on Linux. See ../pc_link.h.
 *
 * Linux can wait on pipes with everything else, so this needs no threads: the run loop reads what the service sends,
 * and frames are written at once, or, when the service is behind, as its pipe has room again.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_link.h"

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#include "btstack_run_loop.h"
#include "tunnel_frame.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_LINK_CHUNK      = 4096,
    PC_LINK_QUEUE_SIZE = 65536, // frames waiting for the service to read its pipe (a USB node holds 8192)
    PC_LINK_PRESENT_MS = 3000,  // the service pings several times a second (usb_link.c)
};

// =============================================================================
// State
// =============================================================================

static int                    pc_link_out = -1;
static btstack_data_source_t  pc_link_source;
static btstack_data_source_t  pc_link_sink;
static bool                   pc_link_waiting; // for room in the service's pipe
static bool                   pc_link_closed;
static btstack_timer_source_t pc_link_closed_timer;
static tunnel_reader_t        pc_link_reader;
static void (*pc_link_on_closed)(void);

// Frames not yet written, a ring.
static uint8_t pc_link_queue[PC_LINK_QUEUE_SIZE];
static size_t  pc_link_queue_start;
static size_t  pc_link_queue_used;

// Silent until the service sends a frame (protocol/tunnel.md §3), so nothing piles up while no one reads.
static bool     pc_link_active;
static uint32_t pc_link_last_frame_ms;
static bool     pc_link_ignored;
static uint32_t pc_link_bytes_in;
static uint32_t pc_link_bytes_out;

// =============================================================================
// Helpers
// =============================================================================

static void pc_link_tell_closed(btstack_timer_source_t *timer)
{
    (void)timer;
    if (pc_link_on_closed != NULL) {
        void (*handler)(void) = pc_link_on_closed;
        pc_link_on_closed     = NULL; // once
        handler();
    }
}

// The service's end is gone. Told from a timer: this can be found out in the middle of sending a frame.
static void pc_link_close(void)
{
    if (pc_link_closed) {
        return;
    }
    pc_link_closed = true;
    btstack_run_loop_remove_data_source(&pc_link_source);
    if (pc_link_waiting) {
        btstack_run_loop_remove_data_source(&pc_link_sink);
        pc_link_waiting = false;
    }
    btstack_run_loop_set_timer_handler(&pc_link_closed_timer, &pc_link_tell_closed);
    btstack_run_loop_set_timer(&pc_link_closed_timer, 0);
    btstack_run_loop_add_timer(&pc_link_closed_timer);
}

// Writes what the pipe takes now; the rest when it has room.
static void pc_link_flush(void)
{
    while (pc_link_queue_used > 0 && !pc_link_closed) {
        size_t  whole   = PC_LINK_QUEUE_SIZE - pc_link_queue_start;
        size_t  count   = pc_link_queue_used < whole ? pc_link_queue_used : whole;
        ssize_t written = write(pc_link_out, &pc_link_queue[pc_link_queue_start], count);
        if (written < 0 && errno == EINTR) {
            continue;
        }
        if (written < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            break;
        }
        if (written <= 0) {
            pc_link_close();
            return;
        }
        pc_link_queue_start = (pc_link_queue_start + (size_t)written) % PC_LINK_QUEUE_SIZE;
        pc_link_queue_used -= (size_t)written;
        pc_link_bytes_out += (uint32_t)written;
    }
    bool wait = pc_link_queue_used > 0;
    if (wait && !pc_link_waiting) {
        btstack_run_loop_add_data_source(&pc_link_sink);
    } else if (!wait && pc_link_waiting) {
        btstack_run_loop_remove_data_source(&pc_link_sink);
    }
    pc_link_waiting = wait;
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_link_on_room(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)source;
    (void)type;
    pc_link_flush();
}

static void pc_link_on_input(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)source;
    (void)type;
    uint8_t chunk[PC_LINK_CHUNK];
    ssize_t got = read(STDIN_FILENO, chunk, sizeof chunk);
    if (got < 0 && (errno == EINTR || errno == EAGAIN)) {
        return;
    }
    if (got <= 0) {
        pc_link_close();
        return;
    }
    size_t length = (size_t)got;
    size_t offset = 0;
    pc_link_bytes_in += (uint32_t)length;
    while (offset < length) {
        size_t taken = tunnel_reader_add(&pc_link_reader, &chunk[offset], length - offset);
        offset += taken;
        bool           found = false;
        tunnel_frame_t frame;
        while (tunnel_reader_next(&pc_link_reader, &frame)) {
            found = true;
            if (pc_link_ignored) {
                continue;
            }
            pc_link_active        = true;
            pc_link_last_frame_ms = btstack_run_loop_get_time_ms();
            tunnel_node_on_frame(&frame);
        }
        if (taken == 0 && !found) {
            break; // can't happen (see tunnel_reader_add); never spin
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_link_set_on_closed(void (*handler)(void))
{
    pc_link_on_closed = handler;
}

void pc_link_text_to_stderr(void)
{
    fflush(stdout);
    // The frames' own copy of standard output; the program's text then goes where standard error goes. With no
    // standard output at all the first frame ends the program (exit 7).
    pc_link_out = fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, STDERR_FILENO + 1);
    dup2(STDERR_FILENO, STDOUT_FILENO);
    setvbuf(stdout, NULL, _IONBF, 0);
}

void pc_link_start(void)
{
    tunnel_reader_init(&pc_link_reader);
    if (pc_link_out >= 0) {
        fcntl(pc_link_out, F_SETFL, fcntl(pc_link_out, F_GETFL) | O_NONBLOCK);
    }
    btstack_run_loop_set_data_source_fd(&pc_link_sink, pc_link_out);
    btstack_run_loop_set_data_source_handler(&pc_link_sink, &pc_link_on_room);
    btstack_run_loop_enable_data_source_callbacks(&pc_link_sink, DATA_SOURCE_CALLBACK_WRITE);
    btstack_run_loop_set_data_source_fd(&pc_link_source, STDIN_FILENO);
    btstack_run_loop_set_data_source_handler(&pc_link_source, &pc_link_on_input);
    btstack_run_loop_enable_data_source_callbacks(&pc_link_source, DATA_SOURCE_CALLBACK_READ);
    btstack_run_loop_add_data_source(&pc_link_source);
}

// What usb_link.h declares ----------------------------------------------------------------------

void usb_link_set_ignored(bool ignored)
{
    pc_link_ignored = ignored;
    if (ignored) {
        pc_link_active = false;
    }
}

bool usb_link_service_present(void)
{
    if (pc_link_ignored) {
        return false;
    }
    return pc_link_active && btstack_run_loop_get_time_ms() - pc_link_last_frame_ms < PC_LINK_PRESENT_MS;
}

bool usb_link_send(const uint8_t *frame, size_t length)
{
    if (pc_link_ignored || !pc_link_active || pc_link_closed || length > PC_LINK_QUEUE_SIZE - pc_link_queue_used) {
        return false;
    }
    size_t end   = (pc_link_queue_start + pc_link_queue_used) % PC_LINK_QUEUE_SIZE;
    size_t first = PC_LINK_QUEUE_SIZE - end < length ? PC_LINK_QUEUE_SIZE - end : length;
    memcpy(&pc_link_queue[end], frame, first);
    memcpy(pc_link_queue, frame + first, length - first);
    pc_link_queue_used += length;
    if (!pc_link_waiting) {
        pc_link_flush();
    }
    return true;
}

void usb_link_print_status(void)
{
    printf("[link] tunnel over standard input and output, %s; %lu bytes in, %lu out, %u queued, %lu junk bytes "
           "skipped\n",
           pc_link_active ? "service talking" : "waiting for the service", (unsigned long)pc_link_bytes_in,
           (unsigned long)pc_link_bytes_out, (unsigned)pc_link_queue_used,
           (unsigned long)pc_link_reader.discarded);
    tunnel_node_print_status();
}
