/*
 * The microphone of headphones (protocol/tunnel.md §25): a voice link beside
 * their sound connection (Hands-Free Profile), in wide band only (mSBC, 16 kHz).
 * While it's open they play what comes over it, and the good sound waits.
 *
 * Nothing of it runs before a microphone is first asked for: neither the
 * profile nor the radio's patch (audio_patch.h).
 */

#ifndef AUDIO_MIC_H
#define AUDIO_MIC_H

// =============================================================================
// Includes
// =============================================================================

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Opens or closes the microphone of the headphones here. How it goes follows
// with tunnel_node_audio_mic().
void audio_mic_set(bool on);

// A frame for the headphones to play while it's open: TUNNEL_AUDIO_VOICE_LEN
// bytes, of which the first two are set here.
void audio_mic_voice(const uint8_t *frame);

// The headphones have gone.
void audio_mic_gone(void);

#endif // AUDIO_MIC_H
