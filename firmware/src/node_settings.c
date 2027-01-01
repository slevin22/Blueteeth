/*
 * Node settings and actions. See node_settings.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "node_settings.h"
#include "tx_power_step.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "hid_classic.h"
#include "hid_kind.h"
#include "hid_le.h"
#include "radio_rest.h"
#include "storage.h"
#include "tunnel_msg.h"

// =============================================================================
// Constants
// =============================================================================

// "Roam Max Devices" and "Roam Status Light": present once changed.
#define NODE_SETTINGS_DEVICES_TAG                                                                  \
    (((uint32_t)'R' << 24) | ((uint32_t)'M' << 16) | ((uint32_t)'D' << 8) | 'V')
#define NODE_SETTINGS_LIGHT_TAG                                                                    \
    (((uint32_t)'R' << 24) | ((uint32_t)'S' << 16) | ((uint32_t)'L' << 8) | 'T')
// "Roam Room Choosing": the five §14 limits, in key order.
#define NODE_SETTINGS_ROOM_TAG                                                                     \
    (((uint32_t)'R' << 24) | ((uint32_t)'R' << 16) | ((uint32_t)'C' << 8) | 'H')
enum { NODE_SETTINGS_ROOM_LEN = 5 };
// "Roam BOOTSEL Pairing" and "Roam Unknown Devices" (§17).
#define NODE_SETTINGS_BOOTSEL_TAG                                                                  \
    (((uint32_t)'R' << 24) | ((uint32_t)'B' << 16) | ((uint32_t)'S' << 8) | 'P')
#define NODE_SETTINGS_UNKNOWN_TAG                                                                  \
    (((uint32_t)'R' << 24) | ((uint32_t)'U' << 16) | ((uint32_t)'N' << 8) | 'K')
// "Roam DiSCovery" (§18).
#define NODE_SETTINGS_FIND_TAG                                                                     \
    (((uint32_t)'R' << 24) | ((uint32_t)'D' << 16) | ((uint32_t)'S' << 8) | 'C')
// "Roam Handoff KiNds" (§14 key 0x0E): present once changed.
#define NODE_SETTINGS_KINDS_TAG                                                                    \
    (((uint32_t)'R' << 24) | ((uint32_t)'H' << 16) | ((uint32_t)'K' << 8) | 'N')
// "Roam Status PaGe" and "Roam Room NaMe" (§13, the node's own page).
#define NODE_SETTINGS_PAGE_TAG                                                                     \
    (((uint32_t)'R' << 24) | ((uint32_t)'S' << 16) | ((uint32_t)'P' << 8) | 'G')
#define NODE_SETTINGS_ROOM_NAME_TAG                                                                \
    (((uint32_t)'R' << 24) | ((uint32_t)'R' << 16) | ((uint32_t)'N' << 8) | 'M')
// "Roam LighT Fitted" and "Roam LighT Level" (§13 keys 0x0F, 0x10): present
// once changed.
#define NODE_SETTINGS_FITTED_TAG                                                                   \
    (((uint32_t)'R' << 24) | ((uint32_t)'L' << 16) | ((uint32_t)'T' << 8) | 'F')
#define NODE_SETTINGS_LEVEL_TAG                                                                    \
    (((uint32_t)'R' << 24) | ((uint32_t)'L' << 16) | ((uint32_t)'T' << 8) | 'L')
// "Roam Rest After" (§13 key 0x11): u16 LE, present once changed.
#define NODE_SETTINGS_REST_TAG                                                                     \
    (((uint32_t)'R' << 24) | ((uint32_t)'R' << 16) | ((uint32_t)'A' << 8) | 'S')
// "Roam Usb PoRt" (§13 key 0x12): present once changed.
#define NODE_SETTINGS_USB_PORT_TAG                                                                 \
    (((uint32_t)'R' << 24) | ((uint32_t)'U' << 16) | ((uint32_t)'P' << 8) | 'R')
// "Roam Console PaDs" (§13 key 0x13): present once changed.
#define NODE_SETTINGS_CONSOLE_KINDS_TAG                                                            \
    (((uint32_t)'R' << 24) | ((uint32_t)'C' << 16) | ((uint32_t)'P' << 8) | 'D')
// "Roam TX Power" (§13 key 0x03): present once changed.
#define NODE_SETTINGS_TX_POWER_TAG                                                                 \
    (((uint32_t)'R' << 24) | ((uint32_t)'T' << 16) | ((uint32_t)'X' << 8) | 'P')

// =============================================================================
// State
// =============================================================================

static bool     node_settings_loaded;
static uint8_t  node_settings_devices = NODE_SETTINGS_DEFAULT_DEVICES;
static uint8_t  node_settings_light_mode = TUNNEL_LIGHT_ON;
static uint8_t  node_settings_kinds      = HID_KIND_ALL;
static bool     node_settings_bootsel_on = true;
static bool     node_settings_find_on = true;
static bool     node_settings_page_on = false;
static char     node_settings_room_text[TUNNEL_MAX_ROOM_NAME + 1];
static uint8_t  node_settings_unknown_mode = TUNNEL_UNKNOWN_DEVICES_REFUSE;
static int8_t   node_settings_tx_dbm = TX_POWER_DEFAULT;
#if BLUETEETH_LIGHT_HW
static light_fitted_t node_settings_fitted = {
    LIGHT_KIND_BOARD, {LIGHT_NO_PIN, LIGHT_NO_PIN, LIGHT_NO_PIN}, 0};
static uint8_t node_settings_level = LIGHT_LEVEL_DEFAULT;
#endif
#if BLUETEETH_CONSOLE_USB
static uint8_t         node_settings_port = TUNNEL_USB_PORT_COMPUTER;
static console_kinds_t node_settings_kinds_shown; // set when loaded
#endif
static uint32_t             node_settings_identify_until_ms;
static bool                 node_settings_identify_on;
static node_settings_room_t node_settings_room_limits = {
    .weak_below    = NODE_SETTINGS_DEFAULT_WEAK_BELOW,
    .refuse_s      = NODE_SETTINGS_DEFAULT_REFUSE_S,
    .handoff_below = NODE_SETTINGS_DEFAULT_HANDOFF_BELOW,
    .handoff_s     = NODE_SETTINGS_DEFAULT_HANDOFF_S,
    .cooldown_s    = NODE_SETTINGS_DEFAULT_COOLDOWN_S,
};

// =============================================================================
// Helpers
// =============================================================================

// Applies one value; false if out of range. Doesn't store.
static bool node_settings_apply_room(uint8_t key, uint8_t value)
{
    node_settings_room_t *room = &node_settings_room_limits;
    int8_t                dbm  = (int8_t)value;
    switch (key) {
    case TUNNEL_SETTING_WEAK_BELOW:
    case TUNNEL_SETTING_HANDOFF_BELOW:
        if (dbm > 0 || dbm < NODE_SETTINGS_MIN_DBM) {
            return false;
        }
        *(key == TUNNEL_SETTING_WEAK_BELOW ? &room->weak_below : &room->handoff_below) = dbm;
        return true;
    case TUNNEL_SETTING_REFUSE_FOR:
        if (value < 1) {
            return false;
        }
        room->refuse_s = value;
        return true;
    case TUNNEL_SETTING_HANDOFF_FOR:
        if (value < 1 || value > NODE_SETTINGS_MAX_HANDOFF_S) {
            return false;
        }
        room->handoff_s = value;
        return true;
    case TUNNEL_SETTING_HANDOFF_COOL:
        if (value < 1) {
            return false;
        }
        room->cooldown_s = value;
        return true;
    default:
        return false;
    }
}

static uint16_t node_settings_rest_s = RADIO_REST_DEFAULT_S;

// Read on first use (see node_settings.h). Until storage is set up the
// defaults are reported, and it's tried again next time.
static void node_settings_load(void)
{
    if (node_settings_loaded) {
        return;
    }
    if (!storage_ready()) {
        return;
    }
    node_settings_loaded = true;
    uint8_t value        = 0;
    if (storage_get(NODE_SETTINGS_DEVICES_TAG, &value, 1) == 1 && value >= 1 &&
        value <= NODE_SETTINGS_MAX_DEVICES) {
        node_settings_devices = value;
    }
    // Firmware before 0.11.18 reads a stored Quiet (2) as out of range and
    // keeps its default, On.
    if (storage_get(NODE_SETTINGS_LIGHT_TAG, &value, 1) == 1 && value <= TUNNEL_LIGHT_QUIET) {
        node_settings_light_mode = value;
    }
    if (storage_get(NODE_SETTINGS_KINDS_TAG, &value, 1) == 1 && value <= HID_KIND_ALL) {
        node_settings_kinds = value;
    }
    if (storage_get(NODE_SETTINGS_BOOTSEL_TAG, &value, 1) == 1 && value <= 1) {
        node_settings_bootsel_on = value == 1;
    }
    if (storage_get(NODE_SETTINGS_FIND_TAG, &value, 1) == 1 && value <= 1) {
        node_settings_find_on = value == 1;
    }
    if (storage_get(NODE_SETTINGS_PAGE_TAG, &value, 1) == 1 && value <= 1) {
        node_settings_page_on = value == 1;
    }
#if BLUETEETH_LIGHT_HW
    uint8_t fitted[LIGHT_FITTED_LEN];
    int     fitted_length = storage_get(NODE_SETTINGS_FITTED_TAG, fitted, sizeof fitted);
    if (fitted_length == LIGHT_FITTED_LEN) {
        light_fitted_from_bytes(fitted, LIGHT_FITTED_LEN, &node_settings_fitted);
    }
    if (storage_get(NODE_SETTINGS_LEVEL_TAG, &value, 1) == 1 && light_level_valid(value)) {
        node_settings_level = value;
    }
#endif
#if BLUETEETH_CONSOLE_USB
    if (storage_get(NODE_SETTINGS_USB_PORT_TAG, &value, 1) == 1 &&
        value <= TUNNEL_USB_PORT_BLUETOOTH) {
        node_settings_port = value;
    }
    uint8_t kinds[CONSOLE_KINDS_VALUE_SIZE];
    if (storage_get(NODE_SETTINGS_CONSOLE_KINDS_TAG, kinds, sizeof kinds) != (int)sizeof kinds ||
        !console_kinds_read(kinds, sizeof kinds, &node_settings_kinds_shown)) {
        node_settings_kinds_shown = CONSOLE_KINDS_DEFAULT;
    }
#endif
    if (storage_get(NODE_SETTINGS_TX_POWER_TAG, &value, 1) == 1) {
        node_settings_tx_dbm = tx_power_step((int8_t)value);
    }
    uint8_t rest[2];
    if (storage_get(NODE_SETTINGS_REST_TAG, rest, sizeof rest) == (int)sizeof rest &&
        radio_rest_valid((uint16_t)(rest[0] | (rest[1] << 8)))) {
        node_settings_rest_s = (uint16_t)(rest[0] | (rest[1] << 8));
    }
    char room_name[TUNNEL_MAX_ROOM_NAME];
    int  room_length = storage_get(NODE_SETTINGS_ROOM_NAME_TAG, room_name, sizeof room_name);
    if (room_length > 0 && room_length <= TUNNEL_MAX_ROOM_NAME &&
        memchr(room_name, '\0', (size_t)room_length) == NULL) {
        memcpy(node_settings_room_text, room_name, (size_t)room_length);
        node_settings_room_text[room_length] = '\0';
    }
    if (storage_get(NODE_SETTINGS_UNKNOWN_TAG, &value, 1) == 1 &&
        value <= TUNNEL_UNKNOWN_DEVICES_ASK) {
        node_settings_unknown_mode = value;
    }
    uint8_t room[NODE_SETTINGS_ROOM_LEN];
    if (storage_get(NODE_SETTINGS_ROOM_TAG, room, sizeof room) == (int)sizeof room) {
        // Each checked as if it came from the service; a bad one keeps its default.
        for (uint8_t i = 0; i < NODE_SETTINGS_ROOM_LEN; i++) {
            node_settings_apply_room((uint8_t)(TUNNEL_SETTING_WEAK_BELOW + i), room[i]);
        }
    }
}

static void node_settings_store(uint32_t tag, uint8_t value)
{
    storage_set(tag, &value, 1);
}

// =============================================================================
// Public API
// =============================================================================

uint8_t node_settings_max_devices(void)
{
    node_settings_load();
    return node_settings_devices;
}

bool node_settings_set_max_devices(uint8_t count)
{
    if (count == 0 || count > NODE_SETTINGS_MAX_DEVICES) {
        return false;
    }
    node_settings_load();
    if (count != node_settings_devices) {
        node_settings_devices = count;
        node_settings_store(NODE_SETTINGS_DEVICES_TAG, count);
        printf("[settings] at most %u device(s) at once\n", (unsigned)count);
    }
    return true;
}

uint16_t node_settings_rest_after(void)
{
    node_settings_load();
    return node_settings_rest_s;
}

bool node_settings_set_rest_after(uint16_t seconds)
{
    if (!radio_rest_valid(seconds)) {
        return false;
    }
    node_settings_load();
    if (seconds != node_settings_rest_s) {
        node_settings_rest_s  = seconds;
        const uint8_t bytes[2] = {(uint8_t)seconds, (uint8_t)(seconds >> 8)};
        storage_set(NODE_SETTINGS_REST_TAG, bytes, sizeof bytes);
        printf("[settings] Bluetooth off after %u s without a server (0: never)\n", seconds);
    }
    return true;
}

uint8_t node_settings_light(void)
{
    node_settings_load();
    return node_settings_light_mode;
}

#if BLUETEETH_LIGHT_HW
light_fitted_t node_settings_light_fitted(void)
{
    node_settings_load();
    return node_settings_fitted;
}

void node_settings_set_light_fitted(const light_fitted_t *fitted)
{
    node_settings_load();
    uint8_t now[LIGHT_FITTED_LEN];
    uint8_t wanted[LIGHT_FITTED_LEN];
    light_fitted_to_bytes(&node_settings_fitted, now);
    light_fitted_to_bytes(fitted, wanted);
    if (memcmp(now, wanted, sizeof now) == 0) {
        return;
    }
    node_settings_fitted = *fitted;
    storage_set(NODE_SETTINGS_FITTED_TAG, wanted, sizeof wanted);
    printf("[settings] light fitted: kind %u\n", fitted->kind);
}

uint8_t node_settings_light_level(void)
{
    node_settings_load();
    return node_settings_level;
}

bool node_settings_set_light_level(uint8_t level)
{
    if (!light_level_valid(level)) {
        return false;
    }
    node_settings_load();
    if (level != node_settings_level) {
        node_settings_level = level;
        node_settings_store(NODE_SETTINGS_LEVEL_TAG, level);
        printf("[settings] light brightness %u%%\n", level);
    }
    return true;
}
#endif

bool node_settings_set_light(uint8_t mode)
{
    if (mode > TUNNEL_LIGHT_QUIET) {
        return false;
    }
    node_settings_load();
    if (mode != node_settings_light_mode) {
        node_settings_light_mode = mode;
        node_settings_store(NODE_SETTINGS_LIGHT_TAG, mode);
        printf("[settings] status light %s\n", mode == TUNNEL_LIGHT_ON      ? "on"
                                               : mode == TUNNEL_LIGHT_QUIET ? "quiet"
                                                                            : "off");
    }
    return true;
}

#if BLUETEETH_CONSOLE_USB
uint8_t node_settings_usb_port(void)
{
    node_settings_load();
    return node_settings_port;
}

bool node_settings_set_usb_port(uint8_t port)
{
    if (port > TUNNEL_USB_PORT_BLUETOOTH) {
        return false;
    }
    node_settings_load();
    if (port != node_settings_port) {
        node_settings_port = port;
        node_settings_store(NODE_SETTINGS_USB_PORT_TAG, port);
        printf("[settings] USB port: %s, from the next start\n",
               port == TUNNEL_USB_PORT_CONSOLE     ? "a game console"
               : port == TUNNEL_USB_PORT_BLUETOOTH ? "a computer; it's a Bluetooth controller"
                                                   : "a computer");
    }
    return true;
}

console_kinds_t node_settings_console_kinds(void)
{
    node_settings_load();
    return node_settings_kinds_shown;
}

bool node_settings_set_console_kinds(const console_kinds_t *kinds)
{
    node_settings_load();
    uint8_t now[CONSOLE_KINDS_VALUE_SIZE], next[CONSOLE_KINDS_VALUE_SIZE];
    console_kinds_write(&node_settings_kinds_shown, now);
    console_kinds_write(kinds, next);
    if (memcmp(now, next, sizeof now) == 0) {
        return false;
    }
    node_settings_kinds_shown = *kinds;
    storage_set(NODE_SETTINGS_CONSOLE_KINDS_TAG, next, sizeof next);
    printf("[settings] a console's controllers: kind %u, %u of them, from the next start\n",
           kinds->kind, kinds->count);
    return true;
}
#endif

int8_t node_settings_tx_power(void)
{
    node_settings_load();
    return node_settings_tx_dbm;
}

int8_t node_settings_set_tx_power(int8_t dbm)
{
    node_settings_load();
    int8_t step = tx_power_step(dbm);
    if (step != node_settings_tx_dbm) {
        node_settings_tx_dbm = step;
        node_settings_store(NODE_SETTINGS_TX_POWER_TAG, (uint8_t)step);
        printf("[settings] Bluetooth transmit power %d dBm\n", step);
    }
    return step;
}

uint8_t node_settings_handoff_kinds(void)
{
    node_settings_load();
    return node_settings_kinds;
}

bool node_settings_set_handoff_kinds(uint8_t kinds)
{
    if (kinds > HID_KIND_ALL) {
        return false;
    }
    node_settings_load();
    if (kinds != node_settings_kinds) {
        node_settings_kinds = kinds;
        node_settings_store(NODE_SETTINGS_KINDS_TAG, kinds);
        printf("[settings] moving mid-session for: %s%s%s%s%s\n",
               kinds & HID_KIND_BIT_MOUSE ? "mice " : "",
               kinds & HID_KIND_BIT_KEYBOARD ? "keyboards " : "",
               kinds & HID_KIND_BIT_CONTROLLER ? "controllers " : "",
               kinds & HID_KIND_BIT_OTHER ? "other devices " : "", kinds == 0 ? "nothing" : "");
    }
    return true;
}

bool node_settings_bootsel_pairing(void)
{
    node_settings_load();
    return node_settings_bootsel_on;
}

void node_settings_set_bootsel_pairing(bool on)
{
    node_settings_load();
    if (on != node_settings_bootsel_on) {
        node_settings_bootsel_on = on;
        node_settings_store(NODE_SETTINGS_BOOTSEL_TAG, on ? 1 : 0);
        printf("[settings] pairing from the BOOTSEL button %s\n", on ? "on" : "off");
    }
}

bool node_settings_find_service(void)
{
    node_settings_load();
    return node_settings_find_on;
}

void node_settings_set_find_service(bool on)
{
    node_settings_load();
    if (on != node_settings_find_on) {
        node_settings_find_on = on;
        node_settings_store(NODE_SETTINGS_FIND_TAG, on ? 1 : 0);
        printf("[settings] finding the service by its beacon %s\n", on ? "on" : "off");
    }
}

bool node_settings_status_page(void)
{
    node_settings_load();
    return node_settings_page_on;
}

void node_settings_set_status_page(bool on)
{
    node_settings_load();
    if (on != node_settings_page_on) {
        node_settings_page_on = on;
        node_settings_store(NODE_SETTINGS_PAGE_TAG, on ? 1 : 0);
        printf("[settings] the node's status page %s\n", on ? "on" : "off");
    }
}

const char *node_settings_room_name(void)
{
    node_settings_load();
    return node_settings_room_text;
}

bool node_settings_set_room_name(const char *name, uint8_t length)
{
    if (length > TUNNEL_MAX_ROOM_NAME || (length > 0 && memchr(name, '\0', length) != NULL)) {
        return false;
    }
    node_settings_load();
    if (strlen(node_settings_room_text) == length &&
        memcmp(node_settings_room_text, name, length) == 0) {
        return true; // unchanged: no flash write
    }
    memcpy(node_settings_room_text, name, length);
    node_settings_room_text[length] = '\0';
    if (length == 0) {
        storage_delete(NODE_SETTINGS_ROOM_NAME_TAG);
    } else {
        storage_set(NODE_SETTINGS_ROOM_NAME_TAG, name, length);
    }
    return true;
}

uint8_t node_settings_unknown_devices(void)
{
    node_settings_load();
    return node_settings_unknown_mode;
}

bool node_settings_set_unknown_devices(uint8_t mode)
{
    if (mode > TUNNEL_UNKNOWN_DEVICES_ASK) {
        return false;
    }
    node_settings_load();
    if (mode != node_settings_unknown_mode) {
        node_settings_unknown_mode = mode;
        node_settings_store(NODE_SETTINGS_UNKNOWN_TAG, mode);
        printf("[settings] unknown devices: %s\n",
               mode == TUNNEL_UNKNOWN_DEVICES_ASK ? "ask the owner" : "refuse");
    }
    return true;
}

void node_settings_identify(uint8_t seconds)
{
    if (seconds == 0) {
        return;
    }
    if (seconds > NODE_SETTINGS_MAX_IDENTIFY_S) {
        seconds = NODE_SETTINGS_MAX_IDENTIFY_S;
    }
    node_settings_identify_on       = true;
    node_settings_identify_until_ms = btstack_run_loop_get_time_ms() + (uint32_t)seconds * 1000u;
}

bool node_settings_identifying(void)
{
    if (node_settings_identify_on &&
        (int32_t)(btstack_run_loop_get_time_ms() - node_settings_identify_until_ms) >= 0) {
        node_settings_identify_on = false;
    }
    return node_settings_identify_on;
}

bool node_settings_device_allowed(void)
{
    int in_use = hid_classic_link_count() + hid_le_link_count();
    return in_use < (int)node_settings_max_devices();
}

const node_settings_room_t *node_settings_room(void)
{
    node_settings_load();
    return &node_settings_room_limits;
}

bool node_settings_set_room(uint8_t key, uint8_t value)
{
    node_settings_load();
    node_settings_room_t before = node_settings_room_limits;
    if (!node_settings_apply_room(key, value)) {
        return false;
    }
    if (memcmp(&before, &node_settings_room_limits, sizeof before) != 0) {
        uint8_t room[NODE_SETTINGS_ROOM_LEN] = {
            (uint8_t)node_settings_room_limits.weak_below,  node_settings_room_limits.refuse_s,
            (uint8_t)node_settings_room_limits.handoff_below, node_settings_room_limits.handoff_s,
            node_settings_room_limits.cooldown_s,
        };
        storage_set(NODE_SETTINGS_ROOM_TAG, room, sizeof room);
        printf("[settings] room choosing: weak link below %d dBm (refuse %u s), handoff below %d "
               "dBm for %u s (cooldown %u s)\n",
               node_settings_room_limits.weak_below, (unsigned)node_settings_room_limits.refuse_s,
               node_settings_room_limits.handoff_below,
               (unsigned)node_settings_room_limits.handoff_s,
               (unsigned)node_settings_room_limits.cooldown_s);
    }
    return true;
}
