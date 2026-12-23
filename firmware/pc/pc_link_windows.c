/*
 * The PC node's link to the service. See pc_link.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_link.h"

#include <Windows.h>
#include <io.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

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

static HANDLE                pc_link_in;
static HANDLE                pc_link_out;
static btstack_data_source_t pc_link_source;
static HANDLE                pc_link_taken;      // set by the run loop when it has taken the chunk
static HANDLE                pc_link_has_output; // set when frames wait in the queue
static uint8_t               pc_link_chunk[PC_LINK_CHUNK];
static DWORD                 pc_link_chunk_length;
static volatile LONG         pc_link_closed; // the service's end is gone
static tunnel_reader_t       pc_link_reader;
static void (*pc_link_on_closed)(void);

// Frames not yet written, a ring shared by the run loop (adds) and the writer thread (removes).
static CRITICAL_SECTION pc_link_lock;
static uint8_t          pc_link_queue[PC_LINK_QUEUE_SIZE];
static size_t           pc_link_queue_start;
static size_t           pc_link_queue_used;

// Silent until the service sends a frame (protocol/tunnel.md §3), so nothing piles up while no one reads.
static bool     pc_link_active;
static uint32_t pc_link_last_frame_ms;
static bool     pc_link_ignored;
static uint32_t pc_link_bytes_in;
static uint32_t pc_link_bytes_out;

// =============================================================================
// Threads
// =============================================================================

static DWORD WINAPI pc_link_reader_thread(LPVOID unused)
{
    (void)unused;
    for (;;) {
        DWORD length = 0;
        if (!ReadFile(pc_link_in, pc_link_chunk, sizeof pc_link_chunk, &length, NULL) || length == 0) {
            InterlockedExchange(&pc_link_closed, 1);
            pc_link_chunk_length = 0;
            SetEvent(pc_link_source.source.handle);
            return 0;
        }
        pc_link_chunk_length = length;
        SignalObjectAndWait(pc_link_source.source.handle, pc_link_taken, INFINITE, FALSE);
    }
}

static DWORD WINAPI pc_link_writer_thread(LPVOID unused)
{
    (void)unused;
    uint8_t block[PC_LINK_CHUNK];
    for (;;) {
        WaitForSingleObject(pc_link_has_output, INFINITE);
        for (;;) {
            EnterCriticalSection(&pc_link_lock);
            size_t count = pc_link_queue_used < sizeof block ? pc_link_queue_used : sizeof block;
            for (size_t i = 0; i < count; i++) {
                block[i] = pc_link_queue[(pc_link_queue_start + i) % PC_LINK_QUEUE_SIZE];
            }
            LeaveCriticalSection(&pc_link_lock);
            if (count == 0) {
                break;
            }
            DWORD written = 0;
            if (!WriteFile(pc_link_out, block, (DWORD)count, &written, NULL)) {
                InterlockedExchange(&pc_link_closed, 1); // the service's end is gone
                SetEvent(pc_link_source.source.handle);
                return 0;
            }
            EnterCriticalSection(&pc_link_lock);
            pc_link_queue_start = (pc_link_queue_start + written) % PC_LINK_QUEUE_SIZE;
            pc_link_queue_used -= written;
            pc_link_bytes_out += written;
            LeaveCriticalSection(&pc_link_lock);
        }
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_link_process(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)source;
    (void)type;
    size_t length = pc_link_chunk_length;
    pc_link_chunk_length = 0;
    pc_link_bytes_in += (uint32_t)length;
    size_t offset = 0;
    while (offset < length) {
        size_t taken = tunnel_reader_add(&pc_link_reader, &pc_link_chunk[offset], length - offset);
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
    if (pc_link_closed) {
        if (pc_link_on_closed != NULL) {
            void (*handler)(void) = pc_link_on_closed;
            pc_link_on_closed     = NULL; // once
            handler();
        }
        return;
    }
    SetEvent(pc_link_taken);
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
    pc_link_in = GetStdHandle(STD_INPUT_HANDLE);
    // A handle of our own for the frames: the _dup2 below closes the one standard output has, and a write to that
    // one then fails (error 6) as if the service had gone.
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    if (!DuplicateHandle(GetCurrentProcess(), out, GetCurrentProcess(), &pc_link_out, 0, FALSE,
                         DUPLICATE_SAME_ACCESS)) {
        pc_link_out = INVALID_HANDLE_VALUE; // no standard output at all: the first frame ends the program (exit 7)
    }
    fflush(stdout);
    // The program's own text now goes where standard error goes; frames use the handle taken above.
    _dup2(_fileno(stderr), _fileno(stdout));
    setvbuf(stdout, NULL, _IONBF, 0);
}

void pc_link_start(void)
{
    InitializeCriticalSection(&pc_link_lock);
    tunnel_reader_init(&pc_link_reader);
    pc_link_taken                 = CreateEvent(NULL, FALSE, FALSE, NULL);
    pc_link_has_output            = CreateEvent(NULL, FALSE, FALSE, NULL);
    pc_link_source.source.handle  = CreateEvent(NULL, FALSE, FALSE, NULL);
    btstack_run_loop_enable_data_source_callbacks(&pc_link_source, DATA_SOURCE_CALLBACK_READ);
    btstack_run_loop_set_data_source_handler(&pc_link_source, &pc_link_process);
    btstack_run_loop_add_data_source(&pc_link_source);
    CreateThread(NULL, 0, &pc_link_reader_thread, NULL, 0, NULL);
    CreateThread(NULL, 0, &pc_link_writer_thread, NULL, 0, NULL);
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
    if (pc_link_ignored || !pc_link_active) {
        return false;
    }
    EnterCriticalSection(&pc_link_lock);
    bool room = length <= PC_LINK_QUEUE_SIZE - pc_link_queue_used;
    if (room) {
        size_t end = (pc_link_queue_start + pc_link_queue_used) % PC_LINK_QUEUE_SIZE;
        for (size_t i = 0; i < length; i++) {
            pc_link_queue[(end + i) % PC_LINK_QUEUE_SIZE] = frame[i];
        }
        pc_link_queue_used += length;
    }
    LeaveCriticalSection(&pc_link_lock);
    if (room) {
        SetEvent(pc_link_has_output);
    }
    return room;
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
