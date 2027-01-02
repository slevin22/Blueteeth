/*
 * The patch that makes voice links work on the CYW43439
 * (third_party/cyw43439-btpatch): without it the radio crashes as one starts.
 * It lives in the radio's memory until that restarts.
 */

#ifndef AUDIO_PATCH_H
#define AUDIO_PATCH_H

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>

// =============================================================================
// Public API
// =============================================================================

// Loads it, if it isn't there. Only once the radio works, and from the BTstack
// run loop. False if this radio's firmware isn't one it fits.
bool audio_patch_load(void);

// Whether the radio has restarted by itself since: it says nothing of it, and
// every Bluetooth connection is gone. About once a second while in use.
bool audio_patch_radio_restarted(void);

#endif // AUDIO_PATCH_H
