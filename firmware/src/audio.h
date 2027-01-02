/*
 * Headphones and speakers (protocol/tunnel.md §25): the node is an A2DP
 * source for one of them at a time, and passes on the SBC packets the service
 * makes. Their buttons and volume come over AVRCP.
 *
 * Its link is hid_classic.c's, as any Classic device's; what it is announced
 * with is made up here. Everything runs on the BTstack run loop.
 */

#ifndef AUDIO_H
#define AUDIO_H

#include <stdbool.h>
#include <stdint.h>

#include "tunnel_msg.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    // Its ID in the device table, where others have their HID connection's:
    // BTstack counts those up from 1.
    AUDIO_DEVICE_ID = 0xFF00,
};

// =============================================================================
// Public API
// =============================================================================

// Sets up A2DP and AVRCP. After gap_set_security_level() and sdp_init(),
// before the radio starts.
void audio_init(void);

// Whether a Bluetooth class of device says headphones, a speaker or such.
bool audio_is_class(uint32_t class_of_device);

// Connects to one for pairing. The Bluetooth status of starting it.
uint8_t audio_connect(const uint8_t address[6]);

// Calls one that is paired here, for AUDIO_CALL_MS: the service wants it on this
// node. Nothing if another is here, a pairing runs, or it's connected.
void audio_call(const uint8_t address[6]);

// An LE advert or scan response was heard: if it's from headphones the service
// listens for (audio_watch.h), it is told.
void audio_on_advert(const uint8_t address[6], bool public_address, int8_t rssi,
                     const uint8_t *advert, uint8_t length);

// One that is paired connected by itself, and its link is encrypted: if it
// doesn't ask for sound soon, the node does.
void audio_link_ready(const uint8_t address[6]);

// Its link ended.
void audio_link_gone(const uint8_t address[6]);

// Whether `address` was turned away because another one plays here, which
// still does.
bool audio_refuses(const uint8_t address[6]);

// The report descriptor it is announced with.
const uint8_t *audio_descriptor(uint16_t *length);

// What the service asks of it.
void audio_play(bool playing, uint16_t keep_ms);
void audio_data(const tunnel_audio_data_t *data);
void audio_set_volume(uint8_t volume);

// The format it takes, but for `dev`. False while there is none.
bool audio_format(tunnel_audio_format_t *format);

// Whether sound is going out.
bool audio_playing(void);

// For audio_mic.c: who is here (false: nobody, ready for sound), and that the
// good sound waits while their microphone is open.
bool audio_address(uint8_t address[6]);
void audio_voice(bool on);

#endif // AUDIO_H
