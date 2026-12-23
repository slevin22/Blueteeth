/*
 * The PC node's data folder and the locks that keep two copies apart. See pc_storage.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_storage.h"

#include <Windows.h>
#include <AclAPI.h>
#include <fcntl.h>
#include <io.h>
#include <sddl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

// =============================================================================
// Constants
// =============================================================================

// FNV-1a, 64 bit: the lock names carry a hash of the adapter path or folder, not the text itself.
#define PC_STORAGE_FNV_OFFSET 0xCBF29CE484222325ULL
#define PC_STORAGE_FNV_PRIME  0x00000100000001B3ULL

#define PC_STORAGE_LOCK_NAME_MAX 64
#define PC_STORAGE_SDDL_MAX      128

// A file this program writes in a folder it made or took over; a folder without it (and not empty) is never used.
#define PC_STORAGE_MARKER ".blueteeth-pc-data"

// Added to the log's name for the one before it (pc_storage_open_log).
#define PC_STORAGE_LOG_OLD ".old"

// =============================================================================
// Helpers
// =============================================================================

static uint64_t pc_storage_hash_lower(const char *text)
{
    uint64_t hash = PC_STORAGE_FNV_OFFSET;
    for (; *text != '\0'; text++) {
        char c = *text;
        if (c >= 'A' && c <= 'Z') {
            c = (char)(c - 'A' + 'a');
        }
        if (c == '/') {
            c = '\\';
        }
        hash = (hash ^ (uint8_t)c) * PC_STORAGE_FNV_PRIME;
    }
    return hash;
}

// Gives the current user full control of `path` and nobody else, for the folder and what is made in it.
static bool pc_storage_make_private(const char *path)
{
    HANDLE token = NULL;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
        return false;
    }
    DWORD size = 0;
    GetTokenInformation(token, TokenUser, NULL, 0, &size);
    TOKEN_USER *user = size ? HeapAlloc(GetProcessHeap(), 0, size) : NULL;
    bool        ok   = false;
    if (user != NULL && GetTokenInformation(token, TokenUser, user, size, &size)) {
        EXPLICIT_ACCESSA access = {
            .grfAccessPermissions = FILE_ALL_ACCESS,
            .grfAccessMode        = SET_ACCESS,
            .grfInheritance       = SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            .Trustee              = {.TrusteeForm = TRUSTEE_IS_SID, .TrusteeType = TRUSTEE_IS_USER,
                                     .ptstrName = (LPSTR)user->User.Sid},
        };
        PACL acl = NULL;
        if (SetEntriesInAclA(1, &access, NULL, &acl) == ERROR_SUCCESS) {
            // PROTECTED: nothing is inherited from the parent folder (which may be shared or synced).
            ok = SetNamedSecurityInfoA((LPSTR)path, SE_FILE_OBJECT,
                                       DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, NULL, NULL,
                                       acl, NULL) == ERROR_SUCCESS;
            LocalFree(acl);
        }
    }
    if (user != NULL) {
        HeapFree(GetProcessHeap(), 0, user);
    }
    CloseHandle(token);
    return ok;
}

// =============================================================================
// Public API
// =============================================================================

// A security descriptor, as SDDL text, giving the current user full control and nobody else; for a folder
// (`container`) inherited by what is made inside. The caller frees `attributes->lpSecurityDescriptor` with LocalFree.
static bool pc_storage_private_attributes(SECURITY_ATTRIBUTES *attributes, bool container)
{
    HANDLE token = NULL;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
        return false;
    }
    DWORD size = 0;
    GetTokenInformation(token, TokenUser, NULL, 0, &size);
    TOKEN_USER *user = size ? HeapAlloc(GetProcessHeap(), 0, size) : NULL;
    bool        ok   = false;
    char       *sid  = NULL;
    if (user != NULL && GetTokenInformation(token, TokenUser, user, size, &size) &&
        ConvertSidToStringSidA(user->User.Sid, &sid)) {
        char sddl[PC_STORAGE_SDDL_MAX];
        // D: a DACL, P: protected (nothing inherited), A;OICI;FA: allow full access, inherited by files and folders.
        snprintf(sddl, sizeof sddl, container ? "D:P(A;OICI;FA;;;%s)" : "D:P(A;;FA;;;%s)", sid);
        attributes->nLength        = sizeof *attributes;
        attributes->bInheritHandle = FALSE;
        ok = ConvertStringSecurityDescriptorToSecurityDescriptorA(sddl, SDDL_REVISION_1,
                                                                  &attributes->lpSecurityDescriptor, NULL) != 0;
    }
    if (sid != NULL) {
        LocalFree(sid);
    }
    if (user != NULL) {
        HeapFree(GetProcessHeap(), 0, user);
    }
    CloseHandle(token);
    return ok;
}

static bool pc_storage_is_empty(const char *folder)
{
    char pattern[PC_STORAGE_PATH_MAX];
    snprintf(pattern, sizeof pattern, "%s\\*", folder);
    WIN32_FIND_DATAA found;
    HANDLE           search = FindFirstFileA(pattern, &found);
    if (search == INVALID_HANDLE_VALUE) {
        return false; // cannot look: do not touch it
    }
    bool empty = true;
    do {
        if (strcmp(found.cFileName, ".") != 0 && strcmp(found.cFileName, "..") != 0) {
            empty = false;
        }
    } while (empty && FindNextFileA(search, &found));
    FindClose(search);
    return empty;
}

static bool pc_storage_has_marker(const char *folder)
{
    char path[PC_STORAGE_PATH_MAX];
    snprintf(path, sizeof path, "%s\\%s", folder, PC_STORAGE_MARKER);
    DWORD attributes = GetFileAttributesA(path);
    return attributes != INVALID_FILE_ATTRIBUTES && !(attributes & FILE_ATTRIBUTE_DIRECTORY);
}

static bool pc_storage_write_marker(const char *folder)
{
    char path[PC_STORAGE_PATH_MAX];
    snprintf(path, sizeof path, "%s\\%s", folder, PC_STORAGE_MARKER);
    HANDLE file = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        return false;
    }
    static const char text[] = "Blueteeth PC node data folder. Holds pairing keys; keep it private.\r\n";
    DWORD             written;
    bool              ok = WriteFile(file, text, sizeof text - 1, &written, NULL) != 0;
    CloseHandle(file);
    return ok;
}

bool pc_storage_open_folder(const char *folder, char *full, size_t full_size)
{
    DWORD length = GetFullPathNameA(folder, (DWORD)full_size, full, NULL);
    if (length == 0 || length >= full_size) {
        fprintf(stderr, "the data folder name is not usable\n");
        return false;
    }

    SECURITY_ATTRIBUTES attributes = {0};
    if (!pc_storage_private_attributes(&attributes, true)) {
        fprintf(stderr, "cannot prepare the owner-only access list (error %lu); not starting\n", GetLastError());
        return false;
    }
    // Made already private: there is no moment when it is readable by others.
    bool made = CreateDirectoryA(full, &attributes) != 0;
    LocalFree(attributes.lpSecurityDescriptor);
    if (made) {
        if (!pc_storage_write_marker(full)) {
            fprintf(stderr, "cannot write in the new data folder (error %lu); not starting\n", GetLastError());
            return false;
        }
        return true;
    }
    if (GetLastError() != ERROR_ALREADY_EXISTS) {
        fprintf(stderr, "cannot make the data folder (error %lu); its parent folder must exist\n", GetLastError());
        return false;
    }

    // An existing folder is used only if this program made it (its marker is there; its access list is already
    // ours) or it is empty. Anything else may be someone's own folder: nothing is changed, nothing is written.
    if (pc_storage_has_marker(full)) {
        return true;
    }
    if (!pc_storage_is_empty(full)) {
        fprintf(stderr,
                "that folder already holds other files and was not made by this program; not using it and "
                "changing nothing. Give a new or empty folder with --data\n");
        return false;
    }
    if (!pc_storage_make_private(full) || !pc_storage_write_marker(full)) {
        fprintf(stderr, "cannot limit the empty data folder to its owner (error %lu); not starting\n",
                GetLastError());
        return false;
    }
    return true;
}

int pc_storage_open_log(const char *path)
{
    char full[PC_STORAGE_PATH_MAX];
    char old[PC_STORAGE_PATH_MAX + sizeof PC_STORAGE_LOG_OLD];
    DWORD length = GetFullPathNameA(path, sizeof full, full, NULL);
    if (length == 0 || length >= sizeof full) {
        fprintf(stderr, "the log file name is not usable\n");
        return -1;
    }
    WIN32_FILE_ATTRIBUTE_DATA found;
    if (GetFileAttributesExA(full, GetFileExInfoStandard, &found) &&
        (found.nFileSizeHigh != 0 || found.nFileSizeLow > PC_STORAGE_LOG_MAX)) {
        snprintf(old, sizeof old, "%s%s", full, PC_STORAGE_LOG_OLD);
        MoveFileExA(full, old, MOVEFILE_REPLACE_EXISTING); // if it can't be moved it is added to, as before
    }

    SECURITY_ATTRIBUTES attributes = {0};
    if (!pc_storage_private_attributes(&attributes, false)) {
        fprintf(stderr, "cannot prepare the owner-only access list for the log (error %lu); not starting\n",
                GetLastError());
        return -1;
    }
    // Made already private, as the data folder is. The access list is used only when the file is made here.
    // Others may read it while it is written (to follow it), which the access list still limits to the owner.
    HANDLE file = CreateFileA(full, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_DELETE, &attributes, OPEN_ALWAYS,
                              FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD  error = GetLastError();
    LocalFree(attributes.lpSecurityDescriptor);
    if (file == INVALID_HANDLE_VALUE) {
        fprintf(stderr, "cannot open the log file (error %lu); its folder must exist\n", error);
        return -1;
    }
    int descriptor = _open_osfhandle((intptr_t)file, _O_APPEND | _O_TEXT);
    if (descriptor < 0) {
        CloseHandle(file);
        fprintf(stderr, "cannot use the log file\n");
    }
    return descriptor;
}

bool pc_storage_lock(pc_lock_kind_t kind, const char *name)
{
    char lock_name[PC_STORAGE_LOCK_NAME_MAX];
    // "Local\" covers this Windows session only. If the service (stage 2) runs in another session, these names
    // must become "Global\" (and be reachable by both accounts) or a second copy could start.
    snprintf(lock_name, sizeof lock_name, "Local\\blueteeth-pc-%s-%016llx",
             kind == PC_LOCK_ADAPTER ? "adapter" : "folder", (unsigned long long)pc_storage_hash_lower(name));
    HANDLE mutex = CreateMutexA(NULL, TRUE, lock_name);
    if (mutex == NULL) {
        return false;
    }
    if (GetLastError() == ERROR_ALREADY_EXISTS) {
        CloseHandle(mutex);
        return false;
    }
    return true; // held until the process ends
}
