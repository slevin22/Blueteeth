/*
 * Choosing a room. See room.h, docs/room-choosing.md and protocol/tunnel.md
 * §14.
 */

// =============================================================================
// Includes
// =============================================================================

#include "room.h"

#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "hid_classic.h"
#include "hid_kind.h"
#include "hid_le.h"
#include "node_settings.h"
#include "pairing.h"
#include "radio.h"
#include "switch2.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    ROOM_TICK_MS = 250, // link check, CONNECT deadlines, Classic check readings

    // ADV_SEEN: at most one per device per 100 ms; a device not heard for
    // 2 s counts as newly heard (reported at once).
    ROOM_MAX_HEARD     = 12,
    ROOM_ADV_EVERY_MS  = 100,
    ROOM_HEARD_FRESH_MS = 2000,
    // A private address that resolved to none of our bonds isn't looked up
    // again for this long (phones nearby change theirs every few minutes).
    ROOM_FOREIGN_MS = 30000,

    // CONNECT: connected within 5 s, or CONNECT_FAILED 1.
    ROOM_MAX_CONNECTS      = 4,
    ROOM_CONNECT_WITHIN_MS = 5000,

    // Classic weak-link check: readings for 1.5 s after the link comes up.
    ROOM_MAX_CHECKS = 4,
    ROOM_CHECK_MS   = 1500,

    ROOM_MAX_REFUSED = 12,
    ROOM_MAX_LINKS   = NODE_SETTINGS_MAX_DEVICES, // tunnel_node's devices
};

// =============================================================================
// Types and state
// =============================================================================

// A bonded device heard advertising (mode 1), by the address it used.
typedef struct {
    bool      used;
    bool      resolved; // `id` known (always, unless a private address)
    bool      foreign;  // a private address none of our bonds resolves
    bool      sent;
    uint8_t   adv_type;
    bd_addr_t adv;
    uint8_t   id_type;
    bd_addr_t id;
    bool      switch2;
    int8_t    rssi;
    uint8_t   kind;
    uint32_t  heard_ms;
    uint32_t  sent_ms;
} room_heard_t;

// A CONNECT from the service, waiting for hid_le or being made.
typedef struct {
    bool             used;
    bool             started;
    tunnel_connect_t asked; // as the service named it (the identity address)
    uint8_t          target_type;
    bd_addr_t        target; // the address it last advertised with
    bool             switch2;
    uint32_t         deadline_ms;
} room_connect_t;

// A new Classic link being checked.
typedef struct {
    bool             used;
    hci_con_handle_t handle;
    bd_addr_t        address;
    uint32_t         started_ms;
    int32_t          sum;
    uint8_t          count;
} room_check_t;

// A device this node refuses (Classic) or won't connect itself (LE) until
// `until_ms`, and when it last handed it off.
typedef struct {
    bool      used;
    bool      handed_off;
    bool      said; // the first refused request was logged
    uint8_t   transport;
    bd_addr_t address;
    uint32_t  until_ms;
    uint32_t  handoff_ms;
} room_refused_t;

// Once-a-second readings of a connected device, for the handoff average,
// and its kind (from its report descriptor) for moving by kind.
typedef struct {
    int8_t     readings[NODE_SETTINGS_MAX_HANDOFF_S];
    uint8_t    count;
    uint8_t    next;
    bool       letting_go;
    bool       said_kept; // "weak, but stays" was logged this time it was weak
    hid_kind_t kind;
} room_link_t;

static uint8_t        room_mode = TUNNEL_ARBITRATION_NODE;
static room_heard_t   room_heard[ROOM_MAX_HEARD];
static room_connect_t room_connects[ROOM_MAX_CONNECTS];
static room_check_t   room_checks[ROOM_MAX_CHECKS];
static room_refused_t room_refused[ROOM_MAX_REFUSED];
static room_link_t    room_links[ROOM_MAX_LINKS];
// Devices with their own choice for moving mid-session (HANDOFF_OVERRIDES),
// as the service last sent them; kept until the next list or a restart.
static tunnel_handoff_override_t room_overrides[TUNNEL_MAX_HANDOFF_OVERRIDES];
static uint8_t                   room_override_count;
static uint8_t        room_payload[TUNNEL_LINK_SIGNAL_LEN + TUNNEL_ADV_SEEN_LEN];

static bool                                   room_started;
static btstack_timer_source_t                 room_timer;
static btstack_packet_callback_registration_t room_events;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t room_now(void)
{
    return btstack_run_loop_get_time_ms();
}

// Whether `deadline` has passed (wrap-safe).
static bool room_passed(uint32_t now, uint32_t deadline)
{
    return (int32_t)(now - deadline) >= 0;
}

static void room_tick(btstack_timer_source_t *timer);
static void room_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size);

// The timer and RSSI handler start on first use and then keep running.
static void room_start(void)
{
    if (room_started) {
        return;
    }
    room_started         = true;
    room_events.callback = &room_on_event;
    hci_add_event_handler(&room_events);
    btstack_run_loop_set_timer_handler(&room_timer, &room_tick);
    btstack_run_loop_set_timer(&room_timer, ROOM_TICK_MS);
    btstack_run_loop_add_timer(&room_timer);
}

static void room_set_mode(uint8_t mode, const char *why)
{
    if (mode == room_mode) {
        return;
    }
    room_mode = mode;
    printf("[room] %s (%s)\n",
           mode == TUNNEL_ARBITRATION_SERVICE ? "the service chooses LE connections"
                                              : "first come, first served",
           why);
    if (mode == TUNNEL_ARBITRATION_SERVICE) {
        memset(room_heard, 0, sizeof room_heard); // report everything afresh
        room_start();
    }
}

// =============================================================================
// Helpers: refusals
// =============================================================================

static room_refused_t *room_refused_find(uint8_t transport, const uint8_t address[6])
{
    for (int i = 0; i < ROOM_MAX_REFUSED; i++) {
        room_refused_t *entry = &room_refused[i];
        if (entry->used && entry->transport == transport &&
            memcmp(entry->address, address, BD_ADDR_LEN) == 0) {
            return entry;
        }
    }
    return NULL;
}

// Whether an entry still matters: refusing, or remembering a handoff.
static bool room_refused_live(const room_refused_t *entry, uint32_t now)
{
    if (!entry->used) {
        return false;
    }
    uint32_t cooldown_ms = (uint32_t)node_settings_room()->cooldown_s * 1000u;
    return !room_passed(now, entry->until_ms) ||
           (entry->handed_off && !room_passed(now, entry->handoff_ms + cooldown_ms));
}

static room_refused_t *room_refused_get(uint8_t transport, const uint8_t address[6])
{
    room_refused_t *entry = room_refused_find(transport, address);
    if (entry != NULL) {
        return entry;
    }
    uint32_t now = room_now();
    // A free or spent entry, else the one that runs out first.
    room_refused_t *pick = &room_refused[0];
    for (int i = 0; i < ROOM_MAX_REFUSED; i++) {
        if (!room_refused_live(&room_refused[i], now)) {
            pick = &room_refused[i];
            break;
        }
        if ((int32_t)(room_refused[i].until_ms - pick->until_ms) < 0) {
            pick = &room_refused[i];
        }
    }
    memset(pick, 0, sizeof *pick);
    pick->used      = true;
    pick->transport = transport;
    memcpy(pick->address, address, BD_ADDR_LEN);
    pick->until_ms = now;
    return pick;
}

// Frees the entries that no longer matter. Kept, a time that passed over 24.8
// days ago reads as one to come, and the device would be refused again.
static void room_refused_tidy(uint32_t now)
{
    for (int i = 0; i < ROOM_MAX_REFUSED; i++) {
        if (!room_refused_live(&room_refused[i], now)) {
            room_refused[i].used = false;
        }
    }
}

static void room_refuse(uint8_t transport, const uint8_t address[6], uint8_t seconds, bool handoff)
{
    room_start(); // its timer frees the entry
    room_refused_t *entry = room_refused_get(transport, address);
    uint32_t        now   = room_now();
    entry->until_ms       = now + (uint32_t)seconds * 1000u;
    entry->said           = false;
    if (handoff) {
        entry->handed_off = true;
        entry->handoff_ms = now;
    }
}

// Whether the device may be handed off now: not within the cooldown of its
// last handoff.
static bool room_handoff_allowed(uint8_t transport, const uint8_t address[6])
{
    const room_refused_t *entry = room_refused_find(transport, address);
    if (entry == NULL || !entry->handed_off) {
        return true;
    }
    uint32_t cooldown_ms = (uint32_t)node_settings_room()->cooldown_s * 1000u;
    return room_passed(room_now(), entry->handoff_ms + cooldown_ms);
}

// =============================================================================
// Helpers: sending
// =============================================================================

static void room_send_signal(uint8_t type, uint8_t transport, const uint8_t address[6], int8_t rssi,
                             uint8_t seconds)
{
    tunnel_link_signal_t signal = {.transport = transport, .rssi = rssi, .seconds = seconds};
    memcpy(signal.address, address, TUNNEL_ADDRESS_LEN);
    size_t length = tunnel_link_signal_encode(&signal, room_payload, sizeof room_payload);
    tunnel_node_send_message(type, room_payload, length);
}

static void room_send_failed(const tunnel_connect_t *device, uint8_t status)
{
    size_t length = tunnel_connect_failed_encode(device, status, room_payload, sizeof room_payload);
    tunnel_node_send_message(TUNNEL_TYPE_CONNECT_FAILED, room_payload, length);
    printf("[room] CONNECT %s failed (status %u)\n", bd_addr_to_str(device->address),
           (unsigned)status);
}

// =============================================================================
// Helpers: ADV_SEEN
// =============================================================================

static room_heard_t *room_heard_find(uint8_t adv_type, const uint8_t adv[6])
{
    for (int i = 0; i < ROOM_MAX_HEARD; i++) {
        room_heard_t *entry = &room_heard[i];
        if (entry->used && entry->adv_type == adv_type &&
            memcmp(entry->adv, adv, BD_ADDR_LEN) == 0) {
            return entry;
        }
    }
    return NULL;
}

// The newest advertisement heard from the device with identity `id`.
static room_heard_t *room_heard_by_id(const uint8_t id[6])
{
    room_heard_t *best = NULL;
    for (int i = 0; i < ROOM_MAX_HEARD; i++) {
        room_heard_t *entry = &room_heard[i];
        if (entry->used && entry->resolved && memcmp(entry->id, id, BD_ADDR_LEN) == 0 &&
            (best == NULL || (int32_t)(entry->heard_ms - best->heard_ms) > 0)) {
            best = entry;
        }
    }
    return best;
}

// Whether `a` should be replaced before `b`: other devices' addresses
// first, then the longest unheard.
static bool room_heard_sooner(const room_heard_t *a, const room_heard_t *b)
{
    if (a->resolved != b->resolved) {
        return !a->resolved;
    }
    return (int32_t)(a->heard_ms - b->heard_ms) < 0;
}

static room_heard_t *room_heard_add(uint8_t adv_type, const uint8_t adv[6])
{
    room_heard_t *pick = &room_heard[0];
    for (int i = 0; i < ROOM_MAX_HEARD; i++) {
        if (!room_heard[i].used) {
            pick = &room_heard[i];
            break;
        }
        if (room_heard_sooner(&room_heard[i], pick)) {
            pick = &room_heard[i];
        }
    }
    memset(pick, 0, sizeof *pick);
    pick->used     = true;
    pick->adv_type = adv_type;
    memcpy(pick->adv, adv, BD_ADDR_LEN);
    return pick;
}

// Notes a reading; returns whether the device counts as newly heard.
static bool room_heard_note(room_heard_t *entry, int8_t rssi, uint8_t kind)
{
    uint32_t now   = room_now();
    bool     fresh = !entry->sent || now - entry->heard_ms >= ROOM_HEARD_FRESH_MS;
    entry->rssi     = rssi;
    entry->kind     = kind;
    entry->heard_ms = now;
    return fresh;
}

static void room_heard_report(room_heard_t *entry, bool fresh)
{
    if (room_mode != TUNNEL_ARBITRATION_SERVICE || !entry->resolved) {
        return;
    }
    uint32_t now = entry->heard_ms;
    if (!fresh && now - entry->sent_ms < ROOM_ADV_EVERY_MS) {
        return;
    }
    entry->sent    = true;
    entry->sent_ms = now;
    tunnel_adv_seen_t seen = {.address_type = entry->id_type,
                              .rssi         = entry->rssi,
                              .kind         = entry->kind,
                              .flags        = TUNNEL_ADV_FLAG_BONDED};
    memcpy(seen.address, entry->id, TUNNEL_ADDRESS_LEN);
    size_t length = tunnel_adv_seen_encode(&seen, room_payload, sizeof room_payload);
    tunnel_node_send_message(TUNNEL_TYPE_ADV_SEEN, room_payload, length);
}

// =============================================================================
// Helpers: CONNECT
// =============================================================================

static room_connect_t *room_connect_find(const uint8_t address[6])
{
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        room_connect_t *entry = &room_connects[i];
        if (entry->used && (memcmp(entry->asked.address, address, BD_ADDR_LEN) == 0 ||
                            memcmp(entry->target, address, BD_ADDR_LEN) == 0)) {
            return entry;
        }
    }
    return NULL;
}

// Starts the oldest waiting CONNECT if hid_le is free and nothing is pairing.
static void room_connect_next(void)
{
    if (hid_le_busy() || pairing_busy()) {
        return;
    }
    room_connect_t *next = NULL;
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        room_connect_t *entry = &room_connects[i];
        if (entry->used && entry->started) {
            return; // one at a time
        }
        if (entry->used && (next == NULL || (int32_t)(entry->deadline_ms - next->deadline_ms) < 0)) {
            next = entry;
        }
    }
    if (next == NULL) {
        return;
    }
    uint8_t status = hid_le_connect_device(next->target_type, next->target, next->switch2);
    if (status == ERROR_CODE_SUCCESS) {
        next->started = true;
    } else if (status != ERROR_CODE_COMMAND_DISALLOWED) { // not just busy: give up on it
        tunnel_connect_t asked = next->asked;
        next->used             = false;
        room_send_failed(&asked, TUNNEL_CONNECT_TIMED_OUT);
    }
}

// Why this node can't take the device now (a CONNECT_FAILED status), or 0.
static uint8_t room_connect_refusal(const tunnel_connect_t *device, bool switch2)
{
    if (!radio_running() || hci_get_state() != HCI_STATE_WORKING) {
        return TUNNEL_CONNECT_RADIO_OFF;
    }
    if (pairing_busy()) {
        return TUNNEL_CONNECT_PAIRING;
    }
    if (!switch2 && !bonds_le_is_bonded(device->address_type, device->address)) {
        return TUNNEL_CONNECT_NOT_BONDED;
    }
    if (!node_settings_device_allowed()) {
        return TUNNEL_CONNECT_FULL;
    }
    return 0;
}

static void room_on_connect(const tunnel_connect_t *device)
{
    room_start();
    room_heard_t *heard = room_heard_by_id(device->address);
    if (hid_le_has_link(device->address) ||
        (heard != NULL && hid_le_has_link(heard->adv)) || room_connect_find(device->address)) {
        return; // already connected here, or on its way
    }
    bool switch2 = (heard != NULL && heard->switch2) || switch2_is_ours(device->address);
    uint8_t refusal = room_connect_refusal(device, switch2);
    if (refusal != 0) {
        room_send_failed(device, refusal);
        return;
    }
    room_connect_t *entry = NULL;
    for (int i = 0; i < ROOM_MAX_CONNECTS && entry == NULL; i++) {
        if (!room_connects[i].used) {
            entry = &room_connects[i];
        }
    }
    if (entry == NULL) {
        room_send_failed(device, TUNNEL_CONNECT_FULL);
        return;
    }
    memset(entry, 0, sizeof *entry);
    entry->used        = true;
    entry->asked       = *device;
    entry->switch2     = switch2;
    entry->deadline_ms = room_now() + ROOM_CONNECT_WITHIN_MS;
    // Its latest advertisement's address: a private address can't be
    // connected to by the identity.
    entry->target_type = heard != NULL ? heard->adv_type : device->address_type;
    memcpy(entry->target, heard != NULL ? heard->adv : device->address, BD_ADDR_LEN);
    // The service chose this node: a handoff's "don't take it back" is over.
    room_refused_t *refused = room_refused_find(TUNNEL_TRANSPORT_LE, device->address);
    if (refused != NULL) {
        refused->until_ms = room_now();
    }
    printf("[room] CONNECT %s: connecting\n", bd_addr_to_str(device->address));
    room_connect_next();
}

static void room_check_connects(uint32_t now)
{
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        room_connect_t *entry = &room_connects[i];
        if (!entry->used || !room_passed(now, entry->deadline_ms)) {
            continue;
        }
        if (entry->started) {
            hid_le_cancel_connect(entry->target);
        }
        tunnel_connect_t asked = entry->asked;
        entry->used            = false;
        room_send_failed(&asked, TUNNEL_CONNECT_TIMED_OUT);
    }
    room_connect_next();
}

// =============================================================================
// Helpers: the Classic weak-link check
// =============================================================================

static void room_check_finish(room_check_t *check)
{
    check->used                     = false;
    const node_settings_room_t *set = node_settings_room();
    if (check->count == 0) {
        printf("[room] %s: no signal reading; keeping it\n", bd_addr_to_str(check->address));
        hid_classic_signal_ok(check->handle);
        return;
    }
    // Rounded down (towards weaker), like a reading.
    int32_t average = check->sum / check->count;
    if (check->sum < 0 && check->sum % check->count != 0) {
        average--;
    }
    if (set->weak_below == 0 || average >= set->weak_below) {
        printf("[room] %s: signal %ld dBm, fine\n", bd_addr_to_str(check->address), (long)average);
        hid_classic_signal_ok(check->handle);
        return;
    }
    printf("[room] %s: signal %ld dBm is below %d; dropping it and refusing it for %u s\n",
           bd_addr_to_str(check->address), (long)average, set->weak_below,
           (unsigned)set->refuse_s);
    room_send_signal(TUNNEL_TYPE_LINK_WEAK, TUNNEL_TRANSPORT_CLASSIC, check->address,
                     (int8_t)average, set->refuse_s);
    room_refuse(TUNNEL_TRANSPORT_CLASSIC, check->address, set->refuse_s, false);
    gap_disconnect(check->handle);
}

static void room_check_tick(uint32_t now)
{
    for (int i = 0; i < ROOM_MAX_CHECKS; i++) {
        room_check_t *check = &room_checks[i];
        if (!check->used) {
            continue;
        }
        if (room_passed(now, check->started_ms + ROOM_CHECK_MS)) {
            room_check_finish(check);
        } else {
            gap_read_rssi(check->handle); // answered by GAP_EVENT_RSSI_MEASUREMENT
        }
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void room_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != GAP_EVENT_RSSI_MEASUREMENT) {
        return;
    }
    hci_con_handle_t handle = gap_event_rssi_measurement_get_con_handle(packet);
    int8_t           rssi   = (int8_t)gap_event_rssi_measurement_get_rssi(packet);
    if (rssi == TUNNEL_RSSI_UNKNOWN) {
        return;
    }
    for (int i = 0; i < ROOM_MAX_CHECKS; i++) {
        room_check_t *check = &room_checks[i];
        if (check->used && check->handle == handle && check->count < UINT8_MAX) {
            check->sum += rssi;
            check->count++;
        }
    }
}

static void room_tick(btstack_timer_source_t *timer)
{
    uint32_t now = room_now();
    // Mode 1 only while the service can be told what's heard.
    if (room_mode == TUNNEL_ARBITRATION_SERVICE && !tunnel_node_service_present()) {
        room_set_mode(TUNNEL_ARBITRATION_NODE, "lost the service");
    }
    room_check_connects(now);
    room_check_tick(now);
    room_refused_tidy(now);
    btstack_run_loop_set_timer(timer, ROOM_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

// =============================================================================
// Public API: tunnel_node
// =============================================================================

void room_on_sync(void)
{
    room_set_mode(TUNNEL_ARBITRATION_NODE, "a new SYNC");
}

// The device's own choice: HID_KIND_FOLLOW unless the service sent one.
static uint8_t room_override(const uint8_t address[6])
{
    for (uint8_t i = 0; i < room_override_count; i++) {
        if (memcmp(room_overrides[i].address, address, BD_ADDR_LEN) == 0) {
            return room_overrides[i].choice;
        }
    }
    return HID_KIND_FOLLOW;
}

// A new list replaces the old one whole; a bad list changes nothing.
static uint8_t room_on_overrides(const tunnel_frame_t *frame)
{
    tunnel_handoff_override_t entries[TUNNEL_MAX_HANDOFF_OVERRIDES];
    uint8_t                   count = 0;
    if (!tunnel_handoff_overrides_decode(frame->payload, frame->length, entries, &count)) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    memcpy(room_overrides, entries, (size_t)count * sizeof entries[0]);
    room_override_count = count;
    printf("[room] %u device(s) with their own choice for moving mid-session\n", (unsigned)count);
    return 0;
}

uint8_t room_on_frame(const tunnel_frame_t *frame)
{
    if (frame->type == TUNNEL_TYPE_HANDOFF_OVERRIDES) {
        return room_on_overrides(frame);
    }
    if (frame->type == TUNNEL_TYPE_ARBITRATION) {
        uint8_t mode;
        if (!tunnel_arbitration_decode(frame->payload, frame->length, &mode)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        room_set_mode(mode, "ARBITRATION");
        return 0;
    }
    tunnel_connect_t device;
    if (!tunnel_connect_decode(frame->payload, frame->length, &device)) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    room_on_connect(&device);
    return 0;
}

void room_link_up(uint8_t dev, hid_kind_t kind)
{
    if (dev < ROOM_MAX_LINKS) {
        memset(&room_links[dev], 0, sizeof room_links[dev]);
        room_links[dev].kind = kind;
    }
}

void room_link_rssi(uint8_t dev, uint8_t transport, const uint8_t address[6],
                    hci_con_handle_t handle, int8_t rssi)
{
    const node_settings_room_t *set = node_settings_room();
    if (dev >= ROOM_MAX_LINKS || rssi == TUNNEL_RSSI_UNKNOWN) {
        return;
    }
    room_link_t *link             = &room_links[dev];
    link->readings[link->next]    = rssi;
    link->next                    = (uint8_t)((link->next + 1) % NODE_SETTINGS_MAX_HANDOFF_S);
    if (link->count < NODE_SETTINGS_MAX_HANDOFF_S) {
        link->count++;
    }
    uint8_t span = set->handoff_s;
    if (set->handoff_below == 0 || link->letting_go || span == 0 || link->count < span) {
        return;
    }
    int32_t sum = 0;
    for (uint8_t i = 1; i <= span; i++) {
        sum += link->readings[(link->next + NODE_SETTINGS_MAX_HANDOFF_S - i) %
                              NODE_SETTINGS_MAX_HANDOFF_S];
    }
    int32_t average = sum / span;
    if (sum < 0 && sum % span != 0) {
        average--;
    }
    if (average >= set->handoff_below) {
        link->said_kept = false;
        return;
    }
    // LE devices are refused and reported by identity (the bond's address),
    // which a private address isn't.
    bd_addr_t identity;
    memcpy(identity, address, BD_ADDR_LEN);
    if (transport == TUNNEL_TRANSPORT_LE) {
        int index = sm_le_device_index(handle);
        if (index >= 0) {
            int type = 0;
            le_device_db_info(index, &type, identity, NULL);
        }
    }
    uint8_t choice = room_override(identity);
    if (!hid_kind_may_move(link->kind, node_settings_handoff_kinds(), choice)) {
        if (!link->said_kept) {
            link->said_kept = true;
            printf("[room] %s: signal %ld dBm is weak, but it stays: %s\n",
                   bd_addr_to_str(identity), (long)average,
                   choice == HID_KIND_NEVER         ? "its own choice is Never"
                   : link->kind == HID_KIND_UNKNOWN ? "its kind isn't known"
                                                    : "its kind doesn't move");
        }
        return;
    }
    if (!room_handoff_allowed(transport, identity)) {
        return; // handed off less than a cooldown ago: keep it
    }
    link->letting_go = true;
    printf("[room] %s: signal %ld dBm below %d for %u s; handing it off (cooldown %u s)\n",
           bd_addr_to_str(identity), (long)average, set->handoff_below, (unsigned)span,
           (unsigned)set->cooldown_s);
    room_send_signal(TUNNEL_TYPE_HANDOFF, transport, identity, (int8_t)average, set->cooldown_s);
    room_refuse(transport, identity, set->cooldown_s, true);
    gap_disconnect(handle);
}

void room_print_status(void)
{
    uint32_t now = room_now();
    printf("[room] mode %u (%s)\n", (unsigned)room_mode,
           room_mode == TUNNEL_ARBITRATION_SERVICE ? "service chooses" : "first come");
    printf("[room] moving mid-session: kinds 0x%02x, %u device(s) with their own choice\n",
           (unsigned)node_settings_handoff_kinds(), (unsigned)room_override_count);
    for (int i = 0; i < ROOM_MAX_REFUSED; i++) {
        const room_refused_t *entry = &room_refused[i];
        if (entry->used && !room_passed(now, entry->until_ms)) {
            printf("[room] %s %s: left alone for %lu s more\n",
                   entry->transport == TUNNEL_TRANSPORT_CLASSIC ? "classic" : "le",
                   bd_addr_to_str(entry->address),
                   (unsigned long)((entry->until_ms - now + 999u) / 1000u));
        }
    }
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        if (room_connects[i].used) {
            printf("[room] CONNECT %s %s\n", bd_addr_to_str(room_connects[i].asked.address),
                   room_connects[i].started ? "connecting" : "waiting");
        }
    }
}

// =============================================================================
// Public API: pairing
// =============================================================================

void room_pairing_starts(const uint8_t address[6], const uint8_t identity[6])
{
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        room_connect_t *entry = &room_connects[i];
        if (!entry->used || (memcmp(entry->target, address, BD_ADDR_LEN) != 0 &&
                             memcmp(entry->asked.address, identity, BD_ADDR_LEN) != 0)) {
            continue;
        }
        tunnel_connect_t asked = entry->asked;
        entry->used            = false;
        room_send_failed(&asked, TUNNEL_CONNECT_PAIRING);
    }
}

// =============================================================================
// Public API: hid_le
// =============================================================================

bool room_service_decides(void)
{
    if (room_mode == TUNNEL_ARBITRATION_SERVICE && !tunnel_node_service_present()) {
        room_set_mode(TUNNEL_ARBITRATION_NODE, "lost the service");
    }
    return room_mode == TUNNEL_ARBITRATION_SERVICE;
}

void room_le_heard(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type, const uint8_t id[6],
                   int8_t rssi, uint8_t kind, bool switch2)
{
    room_heard_t *entry = room_heard_find(adv_type, adv);
    if (entry == NULL) {
        entry = room_heard_add(adv_type, adv);
    }
    entry->resolved = true;
    entry->id_type  = id_type;
    memcpy(entry->id, id, BD_ADDR_LEN);
    entry->switch2 = switch2;
    room_heard_report(entry, room_heard_note(entry, rssi, kind));
}

bool room_le_heard_private(uint8_t adv_type, const uint8_t adv[6], int8_t rssi, uint8_t kind)
{
    room_heard_t *entry = room_heard_find(adv_type, adv);
    if (entry == NULL) {
        entry = room_heard_add(adv_type, adv);
    }
    uint32_t foreign_since = entry->sent_ms; // when it failed to resolve (see below)
    bool     fresh         = room_heard_note(entry, rssi, kind);
    if (entry->foreign) {
        if (room_now() - foreign_since < ROOM_FOREIGN_MS) {
            return true; // not one of ours: nothing to do
        }
        entry->foreign = false; // try again: a bond may have been added since
    }
    if (!entry->resolved) {
        return false;
    }
    room_heard_report(entry, fresh);
    return true;
}

void room_le_not_ours(uint8_t adv_type, const uint8_t adv[6])
{
    room_heard_t *entry = room_heard_find(adv_type, adv);
    if (entry != NULL && !entry->resolved) {
        entry->foreign = true;
        entry->sent_ms = room_now(); // unused for foreign entries: when it failed
    }
}

void room_le_resolved(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type, const uint8_t id[6])
{
    room_heard_t *entry = room_heard_find(adv_type, adv);
    if (entry == NULL || entry->resolved) {
        return;
    }
    entry->resolved = true;
    entry->id_type  = id_type;
    memcpy(entry->id, id, BD_ADDR_LEN);
    room_heard_report(entry, true);
}

bool room_refusing(uint8_t transport, const uint8_t address[6])
{
    room_refused_t *entry = room_refused_find(transport, address);
    if (entry == NULL || room_passed(room_now(), entry->until_ms)) {
        return false;
    }
    if (!entry->said) {
        entry->said = true;
        printf("[room] %s: not taking it for now (weak link or handed off)\n",
               bd_addr_to_str(address));
    }
    return true;
}

void room_le_connect_result(const uint8_t address[6], uint8_t status)
{
    for (int i = 0; i < ROOM_MAX_CONNECTS; i++) {
        room_connect_t *entry = &room_connects[i];
        if (!entry->used || !entry->started || memcmp(entry->target, address, BD_ADDR_LEN) != 0) {
            continue;
        }
        tunnel_connect_t asked = entry->asked;
        entry->used            = false;
        if (status != ERROR_CODE_SUCCESS) {
            room_send_failed(&asked, TUNNEL_CONNECT_TIMED_OUT);
        }
    }
}

void room_le_unusable(uint8_t address_type, const uint8_t address[6], hci_con_handle_t handle)
{
    // By identity, as the service knows it.
    tunnel_connect_t device = {.address_type = address_type};
    memcpy(device.address, address, BD_ADDR_LEN);
    bond_record_t record;
    if (bonds_le_record(sm_le_device_index(handle), &record)) {
        device.address_type = record.as.le.address_type;
        memcpy(device.address, record.as.le.address, BD_ADDR_LEN);
    }
    memset(&record, 0, sizeof record);
    room_refuse(TUNNEL_TRANSPORT_LE, device.address, node_settings_room()->refuse_s, false);
    if (room_mode == TUNNEL_ARBITRATION_SERVICE) {
        room_send_failed(&device, TUNNEL_CONNECT_TIMED_OUT); // so it can choose another node
    }
}

void room_le_idle(void)
{
    room_connect_next();
}

// =============================================================================
// Public API: hid_classic
// =============================================================================

bool room_classic_check_start(hci_con_handle_t handle, const uint8_t address[6])
{
    if (node_settings_room()->weak_below == 0) {
        return false;
    }
    for (int i = 0; i < ROOM_MAX_CHECKS; i++) {
        room_check_t *check = &room_checks[i];
        if (!check->used) {
            memset(check, 0, sizeof *check);
            check->used       = true;
            check->handle     = handle;
            check->started_ms = room_now();
            memcpy(check->address, address, BD_ADDR_LEN);
            room_start();
            gap_read_rssi(handle);
            return true;
        }
    }
    return false;
}

bool room_classic_link_gone(hci_con_handle_t handle)
{
    bool checking = false;
    for (int i = 0; i < ROOM_MAX_CHECKS; i++) {
        if (room_checks[i].used && room_checks[i].handle == handle) {
            room_checks[i].used = false;
            checking            = true;
        }
    }
    return checking;
}
