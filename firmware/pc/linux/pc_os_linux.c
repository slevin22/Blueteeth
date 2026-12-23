/*
 * What the PC node asks of Linux. See ../pc_os.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_os.h"

#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "btstack_run_loop_posix.h"
#include "btstack_tlv_posix.h"

// =============================================================================
// State
// =============================================================================

static volatile sig_atomic_t pc_os_stop;
static btstack_tlv_posix_t   pc_os_tlv;

// =============================================================================
// Helpers
// =============================================================================

// A signal can come at any moment, so only leave a note for the run loop.
static void pc_os_on_signal(int number)
{
    (void)number;
    pc_os_stop = 1;
}

static void pc_os_now(struct timespec *now, struct tm *parts)
{
    clock_gettime(CLOCK_REALTIME, now);
    localtime_r(&now->tv_sec, parts);
}

// =============================================================================
// Public API
// =============================================================================

void pc_os_init(void)
{
    umask(S_IRWXG | S_IRWXO);
    signal(SIGPIPE, SIG_IGN);
}

bool pc_os_file_exists(const char *path)
{
    struct stat found;
    return stat(path, &found) == 0 && S_ISREG(found.st_mode);
}

bool pc_os_full_path(const char *path, char *full, size_t full_size)
{
    int length;
    if (path[0] == '/') {
        length = snprintf(full, full_size, "%s", path);
    } else {
        char *here = getcwd(NULL, 0);
        if (here == NULL) {
            return false;
        }
        length = snprintf(full, full_size, "%s/%s", here, path);
        free(here);
    }
    // "folder" and "folder/" are one folder (its lock is taken by name).
    while (length > 1 && (size_t)length < full_size && full[length - 1] == '/') {
        full[--length] = '\0';
    }
    return length > 0 && (size_t)length < full_size;
}

bool pc_os_program_folder(char *folder, size_t folder_size)
{
    ssize_t length = readlink("/proc/self/exe", folder, folder_size);
    if (length <= 0 || (size_t)length >= folder_size) {
        return false;
    }
    folder[length] = '\0';
    char *slash    = strrchr(folder, '/');
    if (slash == NULL) {
        return false;
    }
    *slash = '\0';
    return true;
}

void pc_os_watch_for_stop(void)
{
    struct sigaction action = {.sa_handler = &pc_os_on_signal, .sa_flags = SA_RESTART};
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGTERM, &action, NULL);
    sigaction(SIGHUP, &action, NULL);
}

bool pc_os_stop_asked(void)
{
    return pc_os_stop != 0;
}

uint32_t pc_os_ticks_ms(void)
{
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint32_t)((uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000);
}

void pc_os_time_of_day(char *text, size_t text_size)
{
    struct timespec now;
    struct tm       parts;
    pc_os_now(&now, &parts);
    snprintf(text, text_size, "%02d:%02d:%02d.%03ld", parts.tm_hour, parts.tm_min, parts.tm_sec, now.tv_nsec / 1000000);
}

void pc_os_date_time(char *text, size_t text_size)
{
    struct timespec now;
    struct tm       parts;
    pc_os_now(&now, &parts);
    strftime(text, text_size, "%Y-%m-%d %H:%M:%S", &parts);
}

void pc_os_exact_waits(void)
{
}

bool pc_os_send_text_to(int descriptor)
{
    fflush(stdout);
    fflush(stderr);
    bool ok = dup2(descriptor, STDOUT_FILENO) >= 0 && dup2(descriptor, STDERR_FILENO) >= 0;
    close(descriptor);
    return ok;
}

const btstack_run_loop_t *pc_os_run_loop(void)
{
    return btstack_run_loop_posix_get_instance();
}

const btstack_tlv_t *pc_os_open_tlv(const char *path, void **context)
{
    *context = &pc_os_tlv;
    return btstack_tlv_posix_init_instance(&pc_os_tlv, path);
}
