/*
 * Which board a firmware image was built for. See fw_image.h.
 */

#include "fw_image.h"

#include <string.h>

// =============================================================================
// Helpers
// =============================================================================

static uint32_t fw_image_word(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

// The image offset of a flash address, if `length` bytes from there are in it.
static bool fw_image_offset(uint32_t address, uint32_t base, size_t size, size_t length,
                            size_t *out)
{
    if (address < base) {
        return false;
    }
    size_t offset = (size_t)(address - base);
    if (offset > size || length > size - offset) {
        return false;
    }
    *out = offset;
    return true;
}

// =============================================================================
// Public API
// =============================================================================

bool fw_image_board(const uint8_t *image, size_t size, uint32_t base, char *out,
                    size_t out_size)
{
    if (out_size == 0) {
        return false;
    }
    out[0]        = '\0';
    size_t search = size < FW_IMAGE_SEARCH ? size : FW_IMAGE_SEARCH;
    for (size_t at = 0; at + 20 <= search; at += 4) {
        if (fw_image_word(image + at) != FW_IMAGE_BI_START ||
            fw_image_word(image + at + 16) != FW_IMAGE_BI_END) {
            continue;
        }
        size_t start;
        size_t end;
        if (!fw_image_offset(fw_image_word(image + at + 4), base, size, 0, &start) ||
            !fw_image_offset(fw_image_word(image + at + 8), base, size, 0, &end) || end < start) {
            return false;
        }
        // Each entry of the table points at a structure: type u16, tag u16,
        // then for ID-and-string: id u32, string pointer u32.
        for (size_t entry = start; entry + 4 <= end; entry += 4) {
            size_t item;
            if (!fw_image_offset(fw_image_word(image + entry), base, size, 12, &item)) {
                continue; // in RAM, or not ours to read
            }
            const uint8_t *p = image + item;
            if ((p[0] | p[1] << 8) != FW_IMAGE_BI_ID_STRING || (p[2] | p[3] << 8) != FW_IMAGE_BI_TAG_RP ||
                fw_image_word(p + 4) != FW_IMAGE_BI_ID_BOARD) {
                continue;
            }
            size_t text;
            if (!fw_image_offset(fw_image_word(p + 8), base, size, 1, &text)) {
                return false;
            }
            size_t n = 0;
            while (n + 1 < out_size && text + n < size && image[text + n] != '\0') {
                out[n] = (char)image[text + n];
                n++;
            }
            if (text + n >= size || image[text + n] != '\0') {
                out[0] = '\0'; // too long, or runs off the image
                return false;
            }
            out[n] = '\0';
            return n > 0;
        }
        return false;
    }
    return false;
}
