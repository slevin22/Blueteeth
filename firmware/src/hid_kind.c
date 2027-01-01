/*
 * Device kinds from report descriptors. See hid_kind.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "hid_kind.h"

// =============================================================================
// Constants
// =============================================================================

// clang-format off
enum {
    // Short item prefix: bTag (4 bits), bType (2), bSize (2) (HID 1.11 §6.2.2.2).
    HID_KIND_TYPE_MAIN   = 0,
    HID_KIND_TYPE_GLOBAL = 1,
    HID_KIND_TYPE_LOCAL  = 2,
    HID_KIND_LONG_ITEM   = 0xFE, // HID 1.11 §6.2.2.3: size byte, tag byte, data

    // Main items (§6.2.2.4).
    HID_KIND_MAIN_INPUT          = 0x8,
    HID_KIND_MAIN_OUTPUT         = 0x9,
    HID_KIND_MAIN_FEATURE        = 0xB,
    HID_KIND_MAIN_COLLECTION     = 0xA,
    HID_KIND_MAIN_END_COLLECTION = 0xC,

    // Global items (§6.2.2.7).
    HID_KIND_GLOBAL_USAGE_PAGE = 0x0,
    HID_KIND_GLOBAL_PUSH       = 0xA,
    HID_KIND_GLOBAL_POP        = 0xB,

    // Local items (§6.2.2.8).
    HID_KIND_LOCAL_USAGE = 0x0,

    HID_KIND_STACK_DEPTH = 4, // Push levels kept; deeper Pushes are ignored

    // HID Usage Tables 1.4 §4, Generic Desktop page.
    HID_KIND_PAGE_GENERIC_DESKTOP = 0x01,
    HID_KIND_GD_POINTER           = 0x01,
    HID_KIND_GD_MOUSE             = 0x02,
    HID_KIND_GD_JOYSTICK          = 0x04,
    HID_KIND_GD_GAME_PAD          = 0x05,
    HID_KIND_GD_KEYBOARD          = 0x06,
    HID_KIND_GD_KEYPAD            = 0x07,

    // audio.c's own collection.
    HID_KIND_PAGE_AUDIO  = 0xFFBA,
    HID_KIND_USAGE_AUDIO = 0x01,

    // USB-IF vendor IDs of makers whose devices are all controllers.
    HID_KIND_VENDOR_NINTENDO = 0x057E,
    HID_KIND_VENDOR_VALVE    = 0x28DE,

    // What the top-level collections said, as bits.
    HID_KIND_SAW_CONTROLLER = 0x01,
    HID_KIND_SAW_KEYBOARD   = 0x02,
    HID_KIND_SAW_MOUSE      = 0x04,
    HID_KIND_SAW_AUDIO      = 0x08,
};
// clang-format on

// =============================================================================
// Helpers
// =============================================================================

// An item's data, little-endian, unsigned (HID 1.11 §6.2.2.2).
static uint32_t hid_kind_data(const uint8_t *data, size_t size)
{
    uint32_t value = 0;
    for (size_t i = 0; i < size; i++) {
        value |= (uint32_t)data[i] << (8 * i);
    }
    return value;
}

// What a top-level collection with this page and usage says.
static uint8_t hid_kind_saw(uint32_t page, uint32_t usage)
{
    if (page == HID_KIND_PAGE_AUDIO && usage == HID_KIND_USAGE_AUDIO) {
        return HID_KIND_SAW_AUDIO;
    }
    if (page != HID_KIND_PAGE_GENERIC_DESKTOP) {
        return 0;
    }
    switch (usage) {
    case HID_KIND_GD_GAME_PAD:
    case HID_KIND_GD_JOYSTICK:
        return HID_KIND_SAW_CONTROLLER;
    case HID_KIND_GD_KEYBOARD:
    case HID_KIND_GD_KEYPAD:
        return HID_KIND_SAW_KEYBOARD;
    case HID_KIND_GD_MOUSE:
    case HID_KIND_GD_POINTER:
        return HID_KIND_SAW_MOUSE;
    default:
        return 0;
    }
}

// Walks the items and notes what the top-level collections are. A
// collection's usage is the first Usage since the last main item; a 4-byte
// Usage carries its own page in its high half (HID 1.11 §6.2.2.8).
static uint8_t hid_kind_scan(const uint8_t *descriptor, size_t length)
{
    uint32_t page_stack[HID_KIND_STACK_DEPTH] = {0};

    uint8_t  pushed     = 0;
    uint32_t page       = 0;
    bool     have_usage = false;
    uint32_t usage_page = 0;
    uint32_t usage      = 0;
    uint32_t depth      = 0;
    uint8_t  saw        = 0;
    size_t   at         = 0;
    while (at < length) {
        uint8_t prefix = descriptor[at];
        if (prefix == HID_KIND_LONG_ITEM) {
            if (length - at < 3 || length - at - 3 < descriptor[at + 1]) {
                break; // cut short
            }
            at += 3u + descriptor[at + 1];
            continue;
        }
        size_t size = prefix & 0x03u;
        if (size == 3) {
            size = 4;
        }
        if (length - at - 1 < size) {
            break; // cut short
        }
        uint8_t  type  = (uint8_t)((prefix >> 2) & 0x03u);
        uint8_t  tag   = (uint8_t)(prefix >> 4);
        uint32_t value = hid_kind_data(&descriptor[at + 1], size);
        at += 1 + size;
        if (type == HID_KIND_TYPE_GLOBAL) {
            if (tag == HID_KIND_GLOBAL_USAGE_PAGE) {
                page = value;
            } else if (tag == HID_KIND_GLOBAL_PUSH) {
                if (pushed < HID_KIND_STACK_DEPTH) {
                    page_stack[pushed] = page;
                }
                pushed = pushed < UINT8_MAX ? (uint8_t)(pushed + 1) : pushed;
            } else if (tag == HID_KIND_GLOBAL_POP && pushed > 0) {
                pushed--;
                if (pushed < HID_KIND_STACK_DEPTH) {
                    page = page_stack[pushed];
                }
            }
        } else if (type == HID_KIND_TYPE_LOCAL) {
            if (tag == HID_KIND_LOCAL_USAGE && !have_usage) {
                have_usage = true;
                usage_page = size == 4 ? value >> 16 : page;
                usage      = size == 4 ? value & 0xFFFFu : value;
            }
        } else if (type == HID_KIND_TYPE_MAIN) {
            if (tag == HID_KIND_MAIN_COLLECTION) {
                if (depth == 0 && have_usage) {
                    saw |= hid_kind_saw(usage_page, usage);
                }
                depth++;
            } else if (tag == HID_KIND_MAIN_END_COLLECTION) {
                if (depth > 0) {
                    depth--;
                }
            } else if (tag != HID_KIND_MAIN_INPUT && tag != HID_KIND_MAIN_OUTPUT &&
                       tag != HID_KIND_MAIN_FEATURE) {
                continue; // a reserved main tag: not a main item, locals kept
            }
            have_usage = false; // locals last until the next main item
        }
    }
    return saw;
}

// =============================================================================
// Public API
// =============================================================================

hid_kind_t hid_kind_classify(const uint8_t *descriptor, size_t length, uint8_t id_source,
                             uint16_t vendor_id)
{
    uint8_t saw = descriptor == NULL ? 0 : hid_kind_scan(descriptor, length);
    if (saw & HID_KIND_SAW_AUDIO) {
        return HID_KIND_AUDIO;
    }
    if (id_source != 0 &&
        (vendor_id == HID_KIND_VENDOR_NINTENDO || vendor_id == HID_KIND_VENDOR_VALVE)) {
        return HID_KIND_CONTROLLER;
    }
    if (saw & HID_KIND_SAW_CONTROLLER) {
        return HID_KIND_CONTROLLER;
    }
    if (saw & HID_KIND_SAW_KEYBOARD) {
        return HID_KIND_KEYBOARD;
    }
    if (saw & HID_KIND_SAW_MOUSE) {
        return HID_KIND_MOUSE;
    }
    return HID_KIND_OTHER;
}

uint8_t hid_kind_bit(hid_kind_t kind)
{
    switch (kind) {
    case HID_KIND_MOUSE:
        return HID_KIND_BIT_MOUSE;
    case HID_KIND_KEYBOARD:
        return HID_KIND_BIT_KEYBOARD;
    case HID_KIND_CONTROLLER:
        return HID_KIND_BIT_CONTROLLER;
    case HID_KIND_OTHER:
        return HID_KIND_BIT_OTHER;
    default:
        return 0;
    }
}

bool hid_kind_may_move(hid_kind_t kind, uint8_t kinds, uint8_t choice)
{
    if (kind == HID_KIND_UNKNOWN || kind == HID_KIND_AUDIO || choice == HID_KIND_NEVER) {
        return false;
    }
    return choice == HID_KIND_ALWAYS || (kinds & hid_kind_bit(kind)) != 0;
}

const char *hid_kind_name(hid_kind_t kind)
{
    switch (kind) {
    case HID_KIND_MOUSE:
        return "mouse";
    case HID_KIND_KEYBOARD:
        return "keyboard";
    case HID_KIND_CONTROLLER:
        return "controller";
    case HID_KIND_OTHER:
        return "other";
    case HID_KIND_AUDIO:
        return "audio";
    default:
        return "unknown";
    }
}
