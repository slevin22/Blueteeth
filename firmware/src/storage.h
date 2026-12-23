/*
 * The node's small settings and records in flash: BTstack's tag-value store,
 * the one its own bonds are in. Each tag is four letters, listed where it is
 * used.
 */

#ifndef BLUETEETH_STORAGE_H
#define BLUETEETH_STORAGE_H

#include <stdbool.h>
#include <stdint.h>

// Whether the store is set up. Early at start-up it isn't yet: nothing is
// found then, and nothing can be stored.
bool storage_ready(void);

// Copies a tag's value, at most `size` bytes of it. Returns how many bytes
// were copied: 0 if there is no such tag, or the store isn't ready.
int storage_get(uint32_t tag, void *out, uint32_t size);

// Stores a tag's value, replacing an earlier one. False if it couldn't.
bool storage_set(uint32_t tag, const void *data, uint32_t size);

void storage_delete(uint32_t tag);

#endif
