/*
 * The PC node's data folder and the locks that keep two copies apart, on Linux. See ../pc_storage.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_storage.h"
#include "pc_os.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

// =============================================================================
// Constants
// =============================================================================

// FNV-1a, 64 bit: the lock names carry a hash of the adapter path or folder, not the text itself.
#define PC_STORAGE_FNV_OFFSET 0xCBF29CE484222325ULL
#define PC_STORAGE_FNV_PRIME  0x00000100000001B3ULL

// A file this program writes in a folder it made or took over; a folder without it (and not empty) is never used.
#define PC_STORAGE_MARKER  ".blueteeth-pc-data"
#define PC_STORAGE_LOG_OLD ".old"

enum {
    PC_STORAGE_FOLDER_MODE = S_IRWXU,
    PC_STORAGE_FILE_MODE   = S_IRUSR | S_IWUSR,
};

// =============================================================================
// Helpers
// =============================================================================

static uint64_t pc_storage_hash(const char *text)
{
    uint64_t hash = PC_STORAGE_FNV_OFFSET;
    for (; *text != '\0'; text++) {
        hash = (hash ^ (uint8_t)*text) * PC_STORAGE_FNV_PRIME;
    }
    return hash;
}

static bool pc_storage_is_empty(const char *folder)
{
    DIR *opened = opendir(folder);
    if (opened == NULL) {
        return false; // cannot look: do not touch it
    }
    bool                 empty = true;
    const struct dirent *entry;
    while (empty && (entry = readdir(opened)) != NULL) {
        empty = strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0;
    }
    closedir(opened);
    return empty;
}

static bool pc_storage_write_marker(const char *folder)
{
    char path[PC_STORAGE_PATH_MAX + sizeof PC_STORAGE_MARKER + 1];
    snprintf(path, sizeof path, "%s/%s", folder, PC_STORAGE_MARKER);
    int file = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, PC_STORAGE_FILE_MODE);
    if (file < 0) {
        return false;
    }
    static const char text[] = "Blueteeth PC node data folder. Holds pairing keys; keep it private.\n";
    bool              ok     = write(file, text, sizeof text - 1) == (ssize_t)(sizeof text - 1);
    close(file);
    return ok;
}

// =============================================================================
// Public API
// =============================================================================

bool pc_storage_open_folder(const char *folder, char *full, size_t full_size)
{
    if (!pc_os_full_path(folder, full, full_size)) {
        fprintf(stderr, "the data folder name is not usable\n");
        return false;
    }
    // Made already private: there is no moment when it is readable by others.
    if (mkdir(full, PC_STORAGE_FOLDER_MODE) == 0) {
        if (!pc_storage_write_marker(full)) {
            fprintf(stderr, "cannot write in the new data folder (%s); not starting\n", strerror(errno));
            return false;
        }
        return true;
    }
    if (errno != EEXIST) {
        fprintf(stderr, "cannot make the data folder (%s); its parent folder must exist\n", strerror(errno));
        return false;
    }

    // An existing folder is used only if this program made it (its marker is there) or it is empty, and it is this
    // account's. Anything else may be someone's own folder: nothing is changed, nothing is written.
    struct stat found;
    if (stat(full, &found) != 0 || !S_ISDIR(found.st_mode) || found.st_uid != geteuid()) {
        fprintf(stderr, "the data folder is not a folder of this account; not using it\n");
        return false;
    }
    char marker[PC_STORAGE_PATH_MAX + sizeof PC_STORAGE_MARKER + 1];
    snprintf(marker, sizeof marker, "%s/%s", full, PC_STORAGE_MARKER);
    bool ours = pc_os_file_exists(marker);
    if (!ours && !pc_storage_is_empty(full)) {
        fprintf(stderr,
                "that folder already holds other files and was not made by this program; not using it and "
                "changing nothing. Give a new or empty folder with --data\n");
        return false;
    }
    if (chmod(full, PC_STORAGE_FOLDER_MODE) != 0 || (!ours && !pc_storage_write_marker(full))) {
        fprintf(stderr, "cannot limit the data folder to its owner (%s); not starting\n", strerror(errno));
        return false;
    }
    return true;
}

int pc_storage_open_log(const char *path)
{
    char full[PC_STORAGE_PATH_MAX];
    if (!pc_os_full_path(path, full, sizeof full)) {
        fprintf(stderr, "the log file name is not usable\n");
        return -1;
    }
    struct stat found;
    if (stat(full, &found) == 0 && S_ISREG(found.st_mode) && found.st_size > PC_STORAGE_LOG_MAX) {
        char old[PC_STORAGE_PATH_MAX + sizeof PC_STORAGE_LOG_OLD];
        snprintf(old, sizeof old, "%s%s", full, PC_STORAGE_LOG_OLD);
        if (rename(full, old) != 0) {
            fprintf(stderr, "cannot set the long log aside (%s); adding to it\n", strerror(errno));
        }
    }
    int file = open(full, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, PC_STORAGE_FILE_MODE);
    if (file < 0) {
        fprintf(stderr, "cannot open the log file (%s); its folder must exist\n", strerror(errno));
    }
    return file;
}

bool pc_storage_lock(pc_lock_kind_t kind, const char *name)
{
    // A socket name in Linux's abstract space: one holder on the whole computer, no file left behind, and free again
    // the moment the program ends, however it ends.
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    int length = snprintf(address.sun_path + 1, sizeof address.sun_path - 1, "blueteeth-pc-%s-%016llx",
                          kind == PC_LOCK_ADAPTER ? "adapter" : "folder", (unsigned long long)pc_storage_hash(name));
    int lock = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (lock < 0) {
        return false;
    }
    socklen_t size = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + (size_t)length);
    if (bind(lock, (const struct sockaddr *)&address, size) != 0) {
        close(lock);
        return false;
    }
    return true; // held until the process ends
}
