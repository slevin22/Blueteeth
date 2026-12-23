/*
 * Cutting a device's name to a length without splitting a UTF-8 character.
 * Pure, so the host tests cover it (tests/test_name_cut.c).
 */
#ifndef BLUETEETH_NAME_CUT_H
#define BLUETEETH_NAME_CUT_H

#include <stddef.h>
#include <stdint.h>

// How many of the name's `length` bytes to keep so that they are at most
// `most`: a character that would be cut is left out whole.
static inline size_t name_cut(const void *name, size_t length, size_t most)
{
    const uint8_t *bytes = name;
    if (length <= most) {
        return length;
    }
    // The first byte left out is the start of a character, unless it
    // continues one (10xxxxxx): then back to that one's start.
    while (most > 0 && (bytes[most] & 0xC0) == 0x80) {
        most--;
    }
    return most;
}

#endif
