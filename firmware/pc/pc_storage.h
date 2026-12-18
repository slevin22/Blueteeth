/*
 * The PC node's data folder (pairing keys, settings) and the locks that keep two copies apart.
 */

#ifndef BLUETEETH_PC_STORAGE_H
#define BLUETEETH_PC_STORAGE_H

#include <stdbool.h>
#include <stddef.h>

// =============================================================================
// Constants
// =============================================================================

#define PC_STORAGE_PATH_MAX 512
#define PC_STORAGE_LOG_MAX  (4 * 1024 * 1024) // a log this long is set aside when the program next starts

// =============================================================================
// Public API
// =============================================================================

// Turns `folder` (relative or not) into a full path in `full`, creates it if it is missing, and leaves it readable
// by its owner only: the folder's own access list replaces what it inherited, so the keys in it are not readable
// by other accounts. Prints the reason and returns false on failure.
bool pc_storage_open_folder(const char *folder, char *full, size_t full_size);

// What the lock is for.
typedef enum {
    PC_LOCK_ADAPTER, // one copy per adapter
    PC_LOCK_FOLDER,  // one copy per data folder
} pc_lock_kind_t;

// Takes the lock for `name` (an adapter path or a full folder path; case does not matter) until the program ends.
// False when another copy holds it.
bool pc_storage_lock(pc_lock_kind_t kind, const char *name);

// Opens `path` for the program's text (--log), adding to what is there. A file this call makes is readable by its
// owner only, from the moment it exists; one that is already there keeps the access it has. A log over
// PC_STORAGE_LOG_MAX bytes is first set aside as "<path>.old" (replacing the last one), so the two together stay
// bounded however long the node runs between restarts of the service. Returns a C file descriptor, or -1 (the reason
// is printed).
int pc_storage_open_log(const char *path);

#endif // BLUETEETH_PC_STORAGE_H
