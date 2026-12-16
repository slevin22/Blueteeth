/*
 * Which board a firmware image was built for, from its binary info (the
 * SDK's `pico_board` string, what `picotool info` shows as "pico_board").
 * The node checks it before restarting into an update (docs/boards.md):
 * the Pimoroni Pico Plus 2 W and the Pico 2 W are the same chip, but an
 * image built for the other one's flash size would find its storage
 * (pairings, Wi-Fi, node key) in the wrong place. No SDK, so the host
 * tests build it.
 */

#ifndef FW_IMAGE_H
#define FW_IMAGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    FW_IMAGE_SEARCH       = 4096,       // the binary info header is in the first 4 KB
    FW_IMAGE_MAX_BOARD    = 48,         // longest board name read, terminator included
    FW_IMAGE_BI_ID_STRING = 6,          // BINARY_INFO_TYPE_ID_AND_STRING
    FW_IMAGE_BI_TAG_RP    = 0x5052,     // BINARY_INFO_TAG_RASPBERRY_PI ('R', 'P')
};

#define FW_IMAGE_BI_START    0x7188ebf2u // BINARY_INFO_MARKER_START
#define FW_IMAGE_BI_END      0xe71aa390u // BINARY_INFO_MARKER_END
#define FW_IMAGE_BI_ID_BOARD 0xb63cffbbu // BINARY_INFO_ID_RP_PICO_BOARD

// =============================================================================
// Public API
// =============================================================================

// The board name of `image` (`size` bytes, linked to run at `base`, e.g.
// XIP_BASE) into `out`. False if the image has no binary info or no board,
// or its pointers leave the image.
bool fw_image_board(const uint8_t *image, size_t size, uint32_t base, char *out,
                    size_t out_size);

#endif // FW_IMAGE_H
