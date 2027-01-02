// See audio_watch.h.

// =============================================================================
// Includes
// =============================================================================

#include "audio_watch.h"

#include <string.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    AUDIO_WATCH_ADDRESS_LEN = 6,
    AUDIO_WATCH_HEAD        = AUDIO_WATCH_ADDRESS_LEN + 1, // address, name length

    // Advertising data types (Assigned Numbers, 2.3).
    AUDIO_WATCH_AD_SHORT_NAME = 0x08,
    AUDIO_WATCH_AD_NAME       = 0x09,

    // A shortened name says too little below this.
    AUDIO_WATCH_SHORT_LEAST = 8,
};

// =============================================================================
// Types
// =============================================================================

typedef struct {
    const uint8_t *text;
    size_t         length;
} audio_watch_name_t;

typedef struct {
    uint8_t  address[AUDIO_WATCH_ADDRESS_LEN];
    uint8_t  name[AUDIO_WATCH_NAME];
    uint8_t  name_length;
    bool     reported;
    uint32_t reported_ms;
} audio_watch_t;

// =============================================================================
// State
// =============================================================================

static audio_watch_t audio_watched[AUDIO_WATCH_MOST];
static size_t        audio_watch_count;

// =============================================================================
// Helpers
// =============================================================================

static uint8_t audio_watch_lower(uint8_t c)
{
    return c >= 'A' && c <= 'Z' ? (uint8_t)(c - 'A' + 'a') : c;
}

static bool audio_watch_same(const uint8_t *a, const uint8_t *b, size_t length)
{
    for (size_t i = 0; i < length; i++) {
        if (audio_watch_lower(a[i]) != audio_watch_lower(b[i])) {
            return false;
        }
    }
    return true;
}

static bool audio_watch_is_gap(uint8_t c)
{
    return c == '_' || c == '-' || c == ' ';
}

// Without what makers add to the name for LE: "LE_WH-1000XM5", "Flip 6 BLE".
static audio_watch_name_t audio_watch_trim(const uint8_t *text, size_t length)
{
    static const uint8_t LE[]  = {'l', 'e'};
    static const uint8_t BLE[] = {'b', 'l', 'e'};
    if (length > sizeof LE + 1 && audio_watch_is_gap(text[sizeof LE]) &&
        audio_watch_same(text, LE, sizeof LE)) {
        text += sizeof LE + 1;
        length -= sizeof LE + 1;
    }
    if (length > sizeof BLE + 1 && audio_watch_is_gap(text[length - sizeof BLE - 1]) &&
        audio_watch_same(&text[length - sizeof BLE], BLE, sizeof BLE)) {
        length -= sizeof BLE + 1;
    } else if (length > sizeof LE + 1 && audio_watch_is_gap(text[length - sizeof LE - 1]) &&
               audio_watch_same(&text[length - sizeof LE], LE, sizeof LE)) {
        length -= sizeof LE + 1;
    }
    return (audio_watch_name_t){text, length};
}

// The name in an advert, and whether it's all of it. Length 0: none.
static audio_watch_name_t audio_watch_name_in(const uint8_t *advert, size_t length, bool *whole)
{
    size_t at = 0;
    while (at + 1 < length && advert[at] != 0) {
        size_t part = advert[at]; // its type and data
        if (part > length - at - 1) {
            break;
        }
        uint8_t type = advert[at + 1];
        if (type == AUDIO_WATCH_AD_NAME || type == AUDIO_WATCH_AD_SHORT_NAME) {
            *whole = type == AUDIO_WATCH_AD_NAME;
            return audio_watch_trim(&advert[at + 2], part - 1);
        }
        at += part + 1;
    }
    return (audio_watch_name_t){NULL, 0};
}

static bool audio_watch_is_named(const audio_watch_t *one, audio_watch_name_t name, bool whole)
{
    audio_watch_name_t own = audio_watch_trim(one->name, one->name_length);
    if (name.length == 0 || name.length > own.length) {
        return false;
    }
    bool enough = name.length == own.length || (!whole && name.length >= AUDIO_WATCH_SHORT_LEAST);
    return enough && audio_watch_same(name.text, own.text, name.length);
}

// =============================================================================
// Public API
// =============================================================================

bool audio_watch_set(const uint8_t *payload, size_t length)
{
    if (length < 1 || payload[0] > AUDIO_WATCH_MOST) {
        return false;
    }
    audio_watch_t list[AUDIO_WATCH_MOST] = {0};
    size_t        at                     = 1;
    for (size_t i = 0; i < payload[0]; i++) {
        if (length - at < AUDIO_WATCH_HEAD) {
            return false;
        }
        size_t name = payload[at + AUDIO_WATCH_ADDRESS_LEN];
        if (name > AUDIO_WATCH_NAME || length - at - AUDIO_WATCH_HEAD < name) {
            return false;
        }
        memcpy(list[i].address, &payload[at], AUDIO_WATCH_ADDRESS_LEN);
        memcpy(list[i].name, &payload[at + AUDIO_WATCH_HEAD], name);
        list[i].name_length = (uint8_t)name;
        at += AUDIO_WATCH_HEAD + name;
    }
    memcpy(audio_watched, list, sizeof list);
    audio_watch_count = payload[0];
    return true;
}

size_t audio_watch_heard(const uint8_t address[6], bool public_address, const uint8_t *advert,
                         size_t length, uint32_t now_ms, uint8_t which[AUDIO_WATCH_MOST])
{
    if (audio_watch_count == 0) {
        return 0;
    }
    bool               whole = false;
    audio_watch_name_t name  = audio_watch_name_in(advert, length, &whole);
    size_t             found = 0;
    for (size_t i = 0; i < audio_watch_count; i++) {
        audio_watch_t *one = &audio_watched[i];
        bool own = public_address && memcmp(one->address, address, AUDIO_WATCH_ADDRESS_LEN) == 0;
        if (!own && !audio_watch_is_named(one, name, whole)) {
            continue;
        }
        if (one->reported && now_ms - one->reported_ms < AUDIO_WATCH_EVERY_MS) {
            continue;
        }
        one->reported    = true;
        one->reported_ms = now_ms;
        which[found++]   = (uint8_t)i;
    }
    return found;
}

const uint8_t *audio_watch_address(uint8_t which)
{
    return audio_watched[which].address;
}
