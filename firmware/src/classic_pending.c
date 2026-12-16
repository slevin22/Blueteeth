/*
 * Classic connection requests in flight. See classic_pending.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "classic_pending.h"

#include <string.h>

// =============================================================================
// Helpers
// =============================================================================

static bool classic_pending_live(const classic_pending_entry_t *entry, uint32_t now_ms)
{
    return entry->used && (uint32_t)(now_ms - entry->since_ms) < CLASSIC_PENDING_STALE_MS;
}

static classic_pending_entry_t *classic_pending_find(classic_pending_t *pending,
                                                     const uint8_t      address[6])
{
    for (int i = 0; i < CLASSIC_PENDING_MAX; i++) {
        classic_pending_entry_t *entry = &pending->entries[i];
        if (entry->used && memcmp(entry->address, address, 6) == 0) {
            return entry;
        }
    }
    return NULL;
}

// =============================================================================
// Public API
// =============================================================================

bool classic_pending_add(classic_pending_t *pending, const uint8_t address[6], bool unknown,
                         uint32_t now_ms)
{
    classic_pending_entry_t *entry = classic_pending_find(pending, address);
    for (int i = 0; entry == NULL && i < CLASSIC_PENDING_MAX; i++) {
        if (!classic_pending_live(&pending->entries[i], now_ms)) {
            entry = &pending->entries[i];
        }
    }
    if (entry == NULL) {
        return false;
    }
    entry->used = true;
    memcpy(entry->address, address, 6);
    entry->unknown         = unknown;
    entry->class_of_device = 0;
    entry->since_ms        = now_ms;
    return true;
}

void classic_pending_set_class(classic_pending_t *pending, const uint8_t address[6],
                               uint32_t class_of_device)
{
    classic_pending_entry_t *entry = classic_pending_find(pending, address);
    if (entry != NULL) {
        entry->class_of_device = class_of_device;
    }
}

bool classic_pending_take(classic_pending_t *pending, const uint8_t address[6], uint32_t now_ms,
                          classic_pending_entry_t *entry)
{
    classic_pending_entry_t *found = classic_pending_find(pending, address);
    if (found == NULL) {
        return false;
    }
    bool live   = classic_pending_live(found, now_ms);
    *entry      = *found;
    found->used = false;
    return live;
}
