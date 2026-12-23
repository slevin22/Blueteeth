/*
 * What the PC node asks of Windows. See pc_os.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include <Windows.h> // first: btstack.h defines ARRAYSIZE too
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <timeapi.h>

#include "pc_os.h"

#include "btstack_run_loop_windows.h"
#include "btstack_tlv_windows.h"

// =============================================================================
// State
// =============================================================================

static volatile LONG         pc_os_stop; // from Windows' thread
static btstack_tlv_windows_t pc_os_tlv;

// =============================================================================
// Callbacks
// =============================================================================

// Run by Windows on its own thread: the run loop is not safe to touch from here, so only leave a note for it.
static BOOL WINAPI pc_os_on_control_event(DWORD event)
{
    if (event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT && event != CTRL_CLOSE_EVENT) {
        return FALSE;
    }
    InterlockedExchange(&pc_os_stop, 1);
    return TRUE;
}

// =============================================================================
// Public API
// =============================================================================

void pc_os_init(void)
{
}

bool pc_os_file_exists(const char *path)
{
    DWORD attributes = GetFileAttributesA(path);
    return attributes != INVALID_FILE_ATTRIBUTES && !(attributes & FILE_ATTRIBUTE_DIRECTORY);
}

bool pc_os_full_path(const char *path, char *full, size_t full_size)
{
    DWORD length = GetFullPathNameA(path, (DWORD)full_size, full, NULL);
    return length > 0 && length < full_size;
}

bool pc_os_program_folder(char *folder, size_t folder_size)
{
    DWORD length = GetModuleFileNameA(NULL, folder, (DWORD)folder_size);
    char *slash  = length > 0 && length < folder_size ? strrchr(folder, '\\') : NULL;
    if (slash == NULL) {
        return false;
    }
    *slash = '\0';
    return true;
}

void pc_os_watch_for_stop(void)
{
    SetConsoleCtrlHandler(&pc_os_on_control_event, TRUE);
}

bool pc_os_stop_asked(void)
{
    return pc_os_stop != 0;
}

uint32_t pc_os_ticks_ms(void)
{
    return GetTickCount();
}

void pc_os_time_of_day(char *text, size_t text_size)
{
    SYSTEMTIME now;
    GetLocalTime(&now);
    snprintf(text, text_size, "%02u:%02u:%02u.%03u", now.wHour, now.wMinute, now.wSecond, now.wMilliseconds);
}

void pc_os_date_time(char *text, size_t text_size)
{
    SYSTEMTIME now;
    GetLocalTime(&now);
    snprintf(text, text_size, "%04u-%02u-%02u %02u:%02u:%02u", now.wYear, now.wMonth, now.wDay, now.wHour,
             now.wMinute, now.wSecond);
}

void pc_os_exact_waits(void)
{
    timeBeginPeriod(1);
}

bool pc_os_send_text_to(int descriptor)
{
    fflush(stdout);
    fflush(stderr);
    bool ok = _dup2(descriptor, _fileno(stdout)) == 0 && _dup2(descriptor, _fileno(stderr)) == 0;
    _close(descriptor);
    return ok;
}

const btstack_run_loop_t *pc_os_run_loop(void)
{
    return btstack_run_loop_windows_get_instance();
}

const btstack_tlv_t *pc_os_open_tlv(const char *path, void **context)
{
    *context = &pc_os_tlv;
    return btstack_tlv_windows_init_instance(&pc_os_tlv, path);
}
