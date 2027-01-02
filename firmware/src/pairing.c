/*
 * Pairing from the window and bond sync. See pairing.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pairing.h"

#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "discovery.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "node_settings.h"
#include "room.h"
#include "switch2.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    // protocol/tunnel.md §12: PAIR_RESULT always ends a PAIR, at the latest
    // this long after it (or after the last prompt went out).
    PAIRING_TIMEOUT_MS        = 30000,
    PAIRING_PROMPT_TIMEOUT_MS = 60000,

    // A device connected here is let go first, then paired: how often its
    // links are looked at, and how long that may take.
    PAIRING_LET_GO_POLL_MS = 50,
    PAIRING_LET_GO_MS      = 3000,
    // A BOND_PUSH sent before the service saw a new BOND_RECORD still holds
    // the old keys; this long after a pairing, one for that device is refused.
    PAIRING_NEW_BOND_MS = 5000,

    // §17: how long the BOOTSEL button looks for a device, how long an
    // unknown device waits for the owner, and how long one refused (or not
    // answered) is refused without asking again.
    PAIRING_BUTTON_SECONDS = 20,
    PAIRING_ASK_MS         = TUNNEL_UNKNOWN_HOLD_SECONDS * 1000,
    PAIRING_REFUSED_MS     = 60000,
};

// Who started a pairing. All of them report it the same way (PAIR_PROGRESS,
// PAIR_RESULT, the new BOND_RECORD).
enum {
    PAIRING_FROM_WINDOW = 0, // PAIR
    PAIRING_FROM_BUTTON = 1, // BOOTSEL: nobody to answer a prompt
    PAIRING_FROM_ASKED  = 2, // an unknown device the owner allowed (UNKNOWN_ANSWER)
};

// =============================================================================
// State
// =============================================================================

typedef struct {
    bool                   active;
    uint8_t                transport;
    uint8_t                address_type;
    bd_addr_t              address;
    // The identity address of the LE bond it had when the pairing began (the
    // same as `address`, unless that is a private one or there was no bond).
    bd_addr_t              identity;
    hci_con_handle_t       handle; // the link, once there is one
    uint8_t                prompt; // TUNNEL_PROMPT_* waiting for PAIR_INPUT, or 0
    uint8_t                origin; // PAIRING_FROM_*
    btstack_timer_source_t timer;
    bool                   audio; // it plays sound (audio.h)
    // Waiting to connect: for its old links to go, or a scan to end.
    bool                   letting_go;
    btstack_timer_source_t let_go_timer;
    uint32_t               let_go_until_ms;
} pairing_session_t;

// The bond the last pairing made.
typedef struct {
    bool                   valid;
    uint8_t                transport;
    bd_addr_t              address; // the identity address, for LE
    btstack_timer_source_t timer;   // ends `valid`
} pairing_new_bond_t;

// The unknown device the owner is being asked about (one at a time), and the
// last one refused.
typedef struct {
    bool                   active;
    uint8_t                transport;
    uint8_t                address_type;
    bd_addr_t              address;
    btstack_timer_source_t timer;
    bool                   refused;
    bd_addr_t              refused_address;
    btstack_timer_source_t refused_timer; // ends `refused`
} pairing_ask_t;

static pairing_session_t                      pairing;
static pairing_ask_t                          pairing_asked;
static pairing_new_bond_t                     pairing_new_bond;
static bool                                   pairing_button_looking;
static uint8_t                                pairing_payload[TUNNEL_MAX_PAYLOAD];
static bool                                   pairing_registered;
static btstack_packet_callback_registration_t pairing_hci_registration;

// =============================================================================
// Helpers: sending
// =============================================================================

static void pairing_send_address_status(uint8_t type, const uint8_t address[6], uint8_t status)
{
    size_t length = tunnel_address_status_encode(address, status, pairing_payload,
                                                 sizeof pairing_payload);
    tunnel_node_send_message(type, pairing_payload, length);
}

// Sends one bond. The payload holds keys: it's wiped once sent, and never
// printed or logged.
static void pairing_send_bond(const bond_record_t *record, void *context)
{
    (void)context;
    size_t length = tunnel_bond_record_encode(record, pairing_payload, sizeof pairing_payload);
    if (length > 0) {
        tunnel_node_send_message(TUNNEL_TYPE_BOND_RECORD, pairing_payload, length);
    }
    memset(pairing_payload, 0, length);
}

// =============================================================================
// Helpers: the PAIR session
// =============================================================================

static bool pairing_is(const uint8_t address[6])
{
    return pairing.active && memcmp(pairing.address, address, BD_ADDR_LEN) == 0;
}

static void pairing_set_timer(uint32_t ms)
{
    btstack_run_loop_remove_timer(&pairing.timer);
    btstack_run_loop_set_timer(&pairing.timer, ms);
    btstack_run_loop_add_timer(&pairing.timer);
}

// Drops whatever link or connection attempt the session has.
static void pairing_drop_link(void)
{
    if (pairing.transport == TUNNEL_TRANSPORT_LE) {
        hid_le_cancel_connect(pairing.address);
    } else {
        hid_classic_cancel_pair(pairing.address);
    }
    if (pairing.handle != HCI_CON_HANDLE_INVALID) {
        gap_disconnect(pairing.handle);
    }
    btstack_linked_list_iterator_t iterator;
    hci_connections_get_iterator(&iterator);
    while (btstack_linked_list_iterator_has_next(&iterator)) {
        hci_connection_t *link = (hci_connection_t *)btstack_linked_list_iterator_next(&iterator);
        if (memcmp(link->address, pairing.address, BD_ADDR_LEN) == 0 &&
            link->con_handle != HCI_CON_HANDLE_INVALID && link->con_handle != pairing.handle) {
            gap_disconnect(link->con_handle);
        }
    }
}

// Ends the session with PAIR_RESULT `status`. Anything but success drops the
// link too, so a half-paired device doesn't stay connected.
static void pairing_finish(uint8_t status)
{
    if (!pairing.active) {
        return;
    }
    btstack_run_loop_remove_timer(&pairing.timer);
    btstack_run_loop_remove_timer(&pairing.let_go_timer);
    if (status != TUNNEL_PAIR_OK) {
        pairing_drop_link();
    }
    pairing.active = false;
    pairing.prompt = 0;
    printf("[pair] %s: %s (%u)%s\n", bd_addr_to_str(pairing.address),
           status == TUNNEL_PAIR_OK ? "paired" : "not paired", (unsigned)status,
           pairing.origin == PAIRING_FROM_BUTTON ? ", from the BOOTSEL button" : "");
    pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, pairing.address, status);
}

static void pairing_on_timeout(btstack_timer_source_t *timer)
{
    (void)timer;
    if (pairing.prompt != 0) {
        // Whatever was asked goes unanswered: say no, so the stack moves on.
        if (pairing.transport == TUNNEL_TRANSPORT_LE) {
            if (pairing.handle != HCI_CON_HANDLE_INVALID) {
                sm_bonding_decline(pairing.handle);
            }
        } else if (pairing.prompt == TUNNEL_PROMPT_CONFIRM) {
            gap_ssp_confirmation_negative(pairing.address);
        } else if (pairing.prompt == TUNNEL_PROMPT_ENTER_PASSKEY) {
            gap_ssp_passkey_negative(pairing.address);
        }
    }
    pairing_finish(TUNNEL_PAIR_TIMED_OUT);
}

static void pairing_progress(uint8_t step)
{
    pairing_send_address_status(TUNNEL_TYPE_PAIR_PROGRESS, pairing.address, step);
}

// A Bluetooth status or disconnect reason as a PAIR_RESULT status.
static uint8_t pairing_result_for(uint8_t hci_status)
{
    switch (hci_status) {
    case ERROR_CODE_PAGE_TIMEOUT:
        return TUNNEL_PAIR_NOT_FOUND;
    case ERROR_CODE_CONNECTION_TIMEOUT:
    case ERROR_CODE_CONNECTION_ACCEPT_TIMEOUT_EXCEEDED:
    case ERROR_CODE_LMP_RESPONSE_TIMEOUT_LL_RESPONSE_TIMEOUT:
        return TUNNEL_PAIR_TIMED_OUT;
    case ERROR_CODE_COMMAND_DISALLOWED:
    case ERROR_CODE_ACL_CONNECTION_ALREADY_EXISTS:
        return TUNNEL_PAIR_BUSY;
    case ERROR_CODE_MEMORY_CAPACITY_EXCEEDED:
    case ERROR_CODE_CONNECTION_LIMIT_EXCEEDED:
    case ERROR_CODE_CONNECTION_REJECTED_DUE_TO_LIMITED_RESOURCES:
        return TUNNEL_PAIR_TABLE_FULL;
    default:
        return TUNNEL_PAIR_REFUSED;
    }
}

// The session's link went away before the device was announced.
static void pairing_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                 uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET || !pairing.active) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case HCI_EVENT_DISCONNECTION_COMPLETE:
        if (hci_event_disconnection_complete_get_connection_handle(packet) == pairing.handle) {
            pairing.handle = HCI_CON_HANDLE_INVALID;
            pairing_finish(
                pairing_result_for(hci_event_disconnection_complete_get_reason(packet)));
        }
        break;
    case BTSTACK_EVENT_STATE:
        if (btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
            pairing.handle = HCI_CON_HANDLE_INVALID;
            pairing_finish(TUNNEL_PAIR_RADIO_OFF);
        }
        break;
    default:
        break;
    }
}

// =============================================================================
// Helpers: frames from the service
// =============================================================================

// The address the device's bond is under: `address`, or for an LE device
// using a private one its identity address.
static void pairing_identity(bool is_le, uint8_t address_type, const uint8_t address[6],
                             uint8_t identity[6])
{
    bond_record_t record;
    memcpy(identity, address, BD_ADDR_LEN);
    if (is_le && bonds_le_record(bonds_le_lookup(address_type, address), &record)) {
        memcpy(identity, record.as.le.address, BD_ADDR_LEN);
        memset(&record, 0, sizeof record);
    }
}

// Sets up the session (no link yet, unless `handle` is one).
static void pairing_session_start(uint8_t transport, uint8_t address_type,
                                  const uint8_t address[6], uint8_t origin, hci_con_handle_t handle)
{
    if (!pairing_registered) {
        pairing_registered                = true;
        pairing_hci_registration.callback = &pairing_on_hci_event;
        hci_add_event_handler(&pairing_hci_registration);
        btstack_run_loop_set_timer_handler(&pairing.timer, &pairing_on_timeout);
    }
    pairing_new_bond.valid = false;
    pairing.active         = true;
    pairing.letting_go     = false;
    pairing.audio          = false;
    pairing.transport      = transport;
    pairing.address_type = transport == TUNNEL_TRANSPORT_LE ? address_type : 0;
    memcpy(pairing.address, address, BD_ADDR_LEN);
    pairing_identity(transport == TUNNEL_TRANSPORT_LE, address_type, address, pairing.identity);
    pairing.handle = handle;
    pairing.prompt = 0;
    pairing.origin = origin;
    pairing_set_timer(PAIRING_TIMEOUT_MS);
}

// The links to the device at `address`, dropped if `drop`; returns how many.
static int pairing_links(const uint8_t address[6], bool drop)
{
    int found = 0;
    // LE bonds are kept under the device's identity address; a link to it
    // may use a private one, so links are matched by bond too.
    btstack_linked_list_iterator_t iterator;
    hci_connections_get_iterator(&iterator);
    while (btstack_linked_list_iterator_has_next(&iterator)) {
        hci_connection_t *link = (hci_connection_t *)btstack_linked_list_iterator_next(&iterator);
        if (link->con_handle == HCI_CON_HANDLE_INVALID) {
            continue;
        }
        bool same = memcmp(link->address, address, BD_ADDR_LEN) == 0;
        if (!same && link->address_type != BD_ADDR_TYPE_ACL) {
            bond_record_t record;
            same = bonds_le_record(sm_le_device_index(link->con_handle), &record) &&
                   memcmp(record.as.le.address, address, BD_ADDR_LEN) == 0;
            memset(&record, 0, sizeof record);
        }
        if (same) {
            if (drop) {
                gap_disconnect(link->con_handle);
            }
            found++;
        }
    }
    return found;
}

// Its links under either address.
static int pairing_device_links(const uint8_t address[6], const uint8_t identity[6], bool drop)
{
    int found = pairing_links(address, drop);
    if (memcmp(address, identity, BD_ADDR_LEN) != 0) {
        found += pairing_links(identity, drop);
    }
    return found;
}

// Why the node can't pair `address` now (TUNNEL_PAIR_*), or TUNNEL_PAIR_OK.
static uint8_t pairing_refusal(bool is_le, uint8_t address_type, const uint8_t address[6])
{
    if (pairing.active) {
        return TUNNEL_PAIR_BUSY;
    }
    if (hci_get_state() != HCI_STATE_WORKING) {
        return TUNNEL_PAIR_RADIO_OFF;
    }
    // One connected here already is let go first, which makes its room.
    bd_addr_t identity;
    pairing_identity(is_le, address_type, address, identity);
    if (!node_settings_device_allowed() &&
        !(is_le && (hid_le_has_link(address) || hid_le_has_link(identity))) &&
        pairing_device_links(address, identity, false) == 0) {
        return TUNNEL_PAIR_TABLE_FULL; // the node holds its most devices
    }
    if (!bonds_room_for(is_le, address_type, address)) {
        return TUNNEL_PAIR_TABLE_FULL; // a new bond would push out another
    }
    return TUNNEL_PAIR_OK;
}

// Connects to the session's device, to pair. Returns the Bluetooth status.
static uint8_t pairing_connect(void)
{
    return pairing.transport == TUNNEL_TRANSPORT_LE
           ? hid_le_pair(pairing.address_type, pairing.address)
           : pairing.audio ? hid_classic_pair_audio(pairing.address)
                           : hid_classic_pair(pairing.address);
}

// Whether the radio is still ending a scan, which a Classic connection can't
// be started beside.
static bool pairing_scan_in_the_way(void)
{
    return pairing.transport != TUNNEL_TRANSPORT_LE && discovery_ending();
}

static void pairing_on_let_go(btstack_timer_source_t *timer)
{
    pairing.letting_go = false;
    bool    over       = (int32_t)(btstack_run_loop_get_time_ms() - pairing.let_go_until_ms) >= 0;
    bool    scanning   = pairing_scan_in_the_way() && !over;
    uint8_t started    = ERROR_CODE_COMMAND_DISALLOWED; // still connected, or the scan
    if (!scanning && pairing_device_links(pairing.address, pairing.identity, false) == 0) {
        started = pairing_connect();
    }
    if (started == ERROR_CODE_COMMAND_DISALLOWED && !over) {
        pairing.letting_go = true;
        btstack_run_loop_set_timer(timer, PAIRING_LET_GO_POLL_MS);
        btstack_run_loop_add_timer(timer);
    } else if (started != ERROR_CODE_SUCCESS) {
        pairing_finish(pairing_result_for(started));
    }
}

// Pairs a device that is in pairing mode, as PAIR does: connects to it and
// pairs. One paired before gets new keys, and one connected here is let go
// first. A refusal is answered with PAIR_RESULT. Returns whether it started.
static bool pairing_begin(uint8_t transport, uint8_t address_type, const uint8_t address[6],
                          uint8_t origin, bool audio)
{
    bool    is_le  = transport == TUNNEL_TRANSPORT_LE;
    uint8_t status = pairing_refusal(is_le, address_type, address);
    if (status != TUNNEL_PAIR_OK) {
        pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, address, status);
        return false;
    }
    discovery_stop(TUNNEL_SCAN_DONE_PAIRING);

    pairing_session_start(transport, address_type, address, origin, HCI_CON_HANDLE_INVALID);
    pairing.audio = audio && !is_le;
    printf("[pair] pairing %s (%s), from %s\n", bd_addr_to_str(pairing.address),
           is_le ? "le" : "classic",
           origin == PAIRING_FROM_BUTTON  ? "the BOOTSEL button"
           : origin == PAIRING_FROM_ASKED ? "the window (an unknown device, allowed)"
                                          : "the window");
    pairing_progress(TUNNEL_PAIR_STEP_CONNECTING);

    bool held = false;
    if (is_le) {
        held = hid_le_has_link(pairing.address) || hid_le_has_link(pairing.identity);
        room_pairing_starts(pairing.address, pairing.identity);
        hid_le_cancel_connect(pairing.address); // reconnecting with its old bond
        hid_le_cancel_connect(pairing.identity);
    }
    bool linked = pairing_device_links(pairing.address, pairing.identity, true) > 0;
    if (linked || held || pairing_scan_in_the_way()) {
        pairing.letting_go      = true;
        pairing.let_go_until_ms = btstack_run_loop_get_time_ms() + PAIRING_LET_GO_MS;
        btstack_run_loop_remove_timer(&pairing.let_go_timer);
        btstack_run_loop_set_timer_handler(&pairing.let_go_timer, &pairing_on_let_go);
        btstack_run_loop_set_timer(&pairing.let_go_timer, PAIRING_LET_GO_POLL_MS);
        btstack_run_loop_add_timer(&pairing.let_go_timer);
        return true;
    }
    uint8_t started = pairing_connect();
    if (started != ERROR_CODE_SUCCESS) {
        pairing_finish(pairing_result_for(started));
        return false;
    }
    return true;
}

static void pairing_on_pair(const tunnel_pair_t *pair)
{
    (void)pairing_begin(pair->transport, pair->address_type, pair->address, PAIRING_FROM_WINDOW,
                        pair->audio);
}

static void pairing_on_input(const tunnel_pair_prompt_t *input)
{
    if (!pairing_is(input->address)) {
        return; // that pairing is over already
    }
    bool le     = pairing.transport == TUNNEL_TRANSPORT_LE;
    bool reject = input->kind == TUNNEL_INPUT_REJECT;
    uint8_t asked = pairing.prompt;

    if (asked == TUNNEL_PROMPT_CONFIRM && input->kind == TUNNEL_INPUT_ACCEPT) {
        if (le) {
            sm_numeric_comparison_confirm(pairing.handle);
        } else {
            gap_ssp_confirmation_response(pairing.address);
        }
    } else if (asked == TUNNEL_PROMPT_ENTER_PASSKEY && input->kind == TUNNEL_INPUT_PASSKEY) {
        if (le) {
            sm_passkey_input(pairing.handle, input->passkey);
        } else {
            gap_ssp_passkey_response(pairing.address, input->passkey);
        }
    } else if (reject) {
        // Turned down, or the window cancelled: say no to anything asked,
        // and end it.
        if (le && pairing.handle != HCI_CON_HANDLE_INVALID) {
            sm_bonding_decline(pairing.handle);
        } else if (asked == TUNNEL_PROMPT_CONFIRM) {
            gap_ssp_confirmation_negative(pairing.address);
        } else if (asked == TUNNEL_PROMPT_ENTER_PASSKEY) {
            gap_ssp_passkey_negative(pairing.address);
        }
        pairing_finish(TUNNEL_PAIR_CANCELLED);
        return;
    } else {
        return; // nothing asked that this answers (an "accept" of a shown passkey, say)
    }
    pairing.prompt = 0;
    pairing_set_timer(PAIRING_TIMEOUT_MS);
}

// DEV_DROP: "Reconnect Bluetooth" from the window. Drops the link and keeps
// the pairing, with no cooldown, so the device can reconnect at once (to
// this node or another). DEV_DISCONNECTED follows from the HID layer.
static void pairing_on_dev_drop(const uint8_t address[6])
{
    int dropped = pairing_links(address, true);
    printf("[pair] %s: %s\n", bd_addr_to_str(address),
           dropped > 0 ? "link dropped to reconnect (from the window)" : "not connected here");
    pairing_send_address_status(TUNNEL_TYPE_DEV_DROPPED, address,
                                dropped > 0 ? TUNNEL_DEV_DROP_OK : TUNNEL_DEV_DROP_NOT_CONNECTED);
}

// BOND_DELETE: drops any link to the device, then forgets it.
static void pairing_on_bond_delete(const uint8_t address[6])
{
    if (pairing_is(address)) {
        pairing_finish(TUNNEL_PAIR_CANCELLED);
    }
    if (pairing_new_bond.valid && memcmp(pairing_new_bond.address, address, BD_ADDR_LEN) == 0) {
        pairing_new_bond.valid = false; // deleted: a push after this is meant
    }
    (void)pairing_links(address, true);
    bool forgotten = bonds_forget(address);
    printf("[pair] %s: %s\n", bd_addr_to_str(address),
           forgotten ? "forgotten (from the window)" : "wasn't paired");
    pairing_send_address_status(TUNNEL_TYPE_BOND_DELETED, address,
                                forgotten ? TUNNEL_BOND_DELETED_OK : TUNNEL_BOND_NOT_PAIRED);
}

// Whether a pushed bond is for the device being paired: the service sent it
// before it knew, and it would take the place of the new keys. For LE the
// record has the identity address, and the device may use a private one.
static bool pairing_is_for_session(const bond_record_t *record)
{
    if (!pairing.active) {
        return false;
    }
    if (record->kind == BOND_RECORD_CLASSIC) {
        return pairing.transport == TUNNEL_TRANSPORT_CLASSIC &&
               memcmp(record->as.classic.address, pairing.address, BD_ADDR_LEN) == 0;
    }
    if (pairing.transport != TUNNEL_TRANSPORT_LE) {
        return false;
    }
    const bond_le_t *le = &record->as.le;
    if (pairing_expects(le->address) ||
        bonds_le_resolves(le->irk, pairing.address_type, pairing.address)) {
        return true;
    }
    bond_record_t made; // the new one, once there is one
    bool          same = pairing.handle != HCI_CON_HANDLE_INVALID &&
                         bonds_le_record(sm_le_device_index(pairing.handle), &made) &&
                         memcmp(made.as.le.address, le->address, BD_ADDR_LEN) == 0;
    memset(&made, 0, sizeof made);
    return same;
}

// Whether a pushed bond is for the device paired just now, with other keys.
static bool pairing_is_out_of_date(const bond_record_t *record)
{
    bool le = record->kind == BOND_RECORD_LE;
    if (!pairing_new_bond.valid ||
        pairing_new_bond.transport != (le ? TUNNEL_TRANSPORT_LE : TUNNEL_TRANSPORT_CLASSIC)) {
        return false;
    }
    const uint8_t *address = le ? record->as.le.address : record->as.classic.address;
    return memcmp(address, pairing_new_bond.address, BD_ADDR_LEN) == 0 && !bonds_has(record);
}

static void pairing_on_bond_push(const tunnel_frame_t *frame)
{
    bond_record_t record;
    uint8_t       status;
    uint8_t       address[TUNNEL_ADDRESS_LEN] = {0};
    if (frame->length >= 2 + TUNNEL_ADDRESS_LEN) {
        memcpy(address, frame->payload + 2, TUNNEL_ADDRESS_LEN);
    }
    if (!tunnel_bond_record_decode(frame->payload, frame->length, &record)) {
        status = TUNNEL_BOND_PUSH_MALFORMED;
    } else if (pairing_is_for_session(&record) || pairing_is_out_of_date(&record)) {
        status = TUNNEL_BOND_PUSH_PAIRING;
    } else {
        status = bonds_store(&record) == BONDS_STORED ? TUNNEL_BOND_PUSH_STORED
                                                       : TUNNEL_BOND_PUSH_FULL;
    }
    memset(&record, 0, sizeof record);
    pairing_send_address_status(TUNNEL_TYPE_BOND_PUSHED, address, status);
}

// =============================================================================
// Helpers: unknown devices (§17)
// =============================================================================

static bool pairing_asked_is(const uint8_t address[6])
{
    return pairing_asked.active && memcmp(pairing_asked.address, address, BD_ADDR_LEN) == 0;
}

static void pairing_on_refused_over(btstack_timer_source_t *timer)
{
    (void)timer;
    pairing_asked.refused = false;
}

// Not asked about again for a minute: refused, or allowed but it couldn't
// be paired (so a device that keeps asking isn't asked about again and again).
static void pairing_refuse_for_a_while(const uint8_t address[6])
{
    pairing_asked.refused = true;
    memcpy(pairing_asked.refused_address, address, BD_ADDR_LEN);
    btstack_run_loop_remove_timer(&pairing_asked.refused_timer);
    btstack_run_loop_set_timer_handler(&pairing_asked.refused_timer, &pairing_on_refused_over);
    btstack_run_loop_set_timer(&pairing_asked.refused_timer, PAIRING_REFUSED_MS);
    btstack_run_loop_add_timer(&pairing_asked.refused_timer);
}

// Ends the question. Not allowed: the device is refused, and not asked
// about again for a minute.
static void pairing_ask_end(bool allowed)
{
    if (!pairing_asked.active) {
        return;
    }
    btstack_run_loop_remove_timer(&pairing_asked.timer);
    pairing_asked.active = false;
    if (!allowed) {
        pairing_refuse_for_a_while(pairing_asked.address);
        printf("[pair] %s: refused, not paired here\n", bd_addr_to_str(pairing_asked.address));
        if (pairing_asked.transport == TUNNEL_TRANSPORT_CLASSIC) {
            hid_classic_unknown_answer(pairing_asked.address, false);
        }
    }
}

static void pairing_on_ask_timeout(btstack_timer_source_t *timer)
{
    (void)timer;
    printf("[pair] %s: no answer from the owner\n", bd_addr_to_str(pairing_asked.address));
    pairing_ask_end(false);
}

// The owner allowed it: pair it. A Classic device is already connected and
// waiting in the middle of pairing, so the session takes over its link; an
// LE device is connected to, as for PAIR.
static void pairing_on_allowed(void)
{
    uint8_t   transport    = pairing_asked.transport;
    uint8_t   address_type = pairing_asked.address_type;
    bd_addr_t address;
    memcpy(address, pairing_asked.address, BD_ADDR_LEN);
    bool is_le = transport == TUNNEL_TRANSPORT_LE;

    if (is_le) {
        // Can't pair it now (the node full, say): refused for a while, as
        // for a No, so it isn't asked about again at its next advertisement.
        uint8_t status = pairing_refusal(true, address_type, address);
        if (status != TUNNEL_PAIR_OK) {
            pairing_ask_end(false);
            pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, address, status);
            return;
        }
        pairing_ask_end(true);
        if (!pairing_begin(transport, address_type, address, PAIRING_FROM_ASKED, false)) {
            pairing_refuse_for_a_while(address);
        }
        return;
    }
    // Its link already counts against the device limit, checked when it was
    // let in, so only the bond table is checked here.
    hci_connection_t *link   = hci_connection_for_bd_addr_and_type(address, BD_ADDR_TYPE_ACL);
    uint8_t           status = TUNNEL_PAIR_OK;
    if (link == NULL) {
        status = TUNNEL_PAIR_NOT_FOUND;
    } else if (pairing.active) {
        status = TUNNEL_PAIR_BUSY;
    } else if (!bonds_room_for(false, 0, address)) {
        status = TUNNEL_PAIR_TABLE_FULL;
    }
    if (status != TUNNEL_PAIR_OK) {
        pairing_ask_end(false);
        pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, address, status);
        return;
    }
    pairing_ask_end(true);
    pairing_session_start(transport, 0, address, PAIRING_FROM_ASKED, link->con_handle);
    printf("[pair] %s: the owner allowed it; pairing (classic)\n", bd_addr_to_str(address));
    pairing_progress(TUNNEL_PAIR_STEP_PAIRING);
    hid_classic_unknown_answer(address, true);
}

static void pairing_on_unknown_answer(const uint8_t address[6], uint8_t answer)
{
    if (!pairing_asked_is(address)) {
        // Gone, timed out, or never asked: an Allow still gets an answer,
        // so the window doesn't wait for a pairing that won't come.
        if (answer == TUNNEL_UNKNOWN_ALLOW) {
            pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, address, TUNNEL_PAIR_TIMED_OUT);
        }
        return;
    }
    if (answer == TUNNEL_UNKNOWN_ALLOW) {
        pairing_on_allowed();
    } else {
        pairing_ask_end(false);
    }
}

// =============================================================================
// Public API: frames from the service
// =============================================================================

uint8_t pairing_on_frame(const tunnel_frame_t *frame)
{
    switch (frame->type) {
    case TUNNEL_TYPE_SCAN_START:
        if (frame->length < 1) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        if (pairing.active) {
            pairing_scan_done(TUNNEL_SCAN_DONE_PAIRING);
        } else {
            discovery_start_for_service(frame->payload[0]);
        }
        return 0;

    case TUNNEL_TYPE_SCAN_STOP:
        discovery_stop(TUNNEL_SCAN_DONE_STOPPED);
        return 0;

    case TUNNEL_TYPE_PAIR: {
        tunnel_pair_t pair;
        if (!tunnel_pair_decode(frame->payload, frame->length, &pair)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pairing_on_pair(&pair);
        return 0;
    }

    case TUNNEL_TYPE_PAIR_INPUT: {
        tunnel_pair_prompt_t input;
        if (!tunnel_pair_input_decode(frame->payload, frame->length, &input)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pairing_on_input(&input);
        return 0;
    }

    case TUNNEL_TYPE_BOND_DELETE: {
        uint8_t address[TUNNEL_ADDRESS_LEN];
        if (!tunnel_address_decode(frame->payload, frame->length, address)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pairing_on_bond_delete(address);
        return 0;
    }

    case TUNNEL_TYPE_DEV_DROP: {
        uint8_t address[TUNNEL_ADDRESS_LEN];
        if (!tunnel_address_decode(frame->payload, frame->length, address)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pairing_on_dev_drop(address);
        return 0;
    }

    case TUNNEL_TYPE_BONDS_GET: {
        int count = bonds_for_each(&pairing_send_bond, NULL);
        pairing_payload[0] = (uint8_t)(count > 255 ? 255 : count);
        tunnel_node_send_message(TUNNEL_TYPE_BONDS_END, pairing_payload, 1);
        return 0;
    }

    case TUNNEL_TYPE_BOND_PUSH:
        pairing_on_bond_push(frame);
        return 0;

    case TUNNEL_TYPE_UNKNOWN_ANSWER: {
        uint8_t address[TUNNEL_ADDRESS_LEN];
        uint8_t answer;
        if (!tunnel_unknown_answer_decode(frame->payload, frame->length, address, &answer)) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        pairing_on_unknown_answer(address, answer);
        return 0;
    }

    default:
        return TUNNEL_ERROR_UNKNOWN_TYPE; // node → service types
    }
}

bool pairing_busy(void)
{
    return pairing.active;
}

// =============================================================================
// Public API: the BOOTSEL button
// =============================================================================

bool pairing_button_start(void)
{
    if (!node_settings_bootsel_pairing()) {
        printf("[pair] BOOTSEL pressed; pairing from it is turned off (Settings, Pairing)\n");
        return false;
    }
    if (pairing.active) {
        printf("[pair] BOOTSEL pressed; already pairing %s\n", bd_addr_to_str(pairing.address));
        return false;
    }
    if (hci_get_state() != HCI_STATE_WORKING) {
        printf("[pair] BOOTSEL pressed, but Bluetooth is off\n");
        return false;
    }
    if (!node_settings_device_allowed()) {
        printf("[pair] BOOTSEL pressed, but the node holds its most devices\n");
        return false;
    }
    // A scan the window started stops (SCAN_DONE 1); so does an earlier press's.
    pairing_button_looking = discovery_start_for_button(PAIRING_BUTTON_SECONDS);
    if (pairing_button_looking) {
        printf("[pair] BOOTSEL: looking for a device in pairing mode for %u s "
               "(hold BOOTSEL 2 s to stop)\n",
               (unsigned)PAIRING_BUTTON_SECONDS);
    }
    return pairing_button_looking;
}

bool pairing_button_cancel(void)
{
    if (pairing_button_looking) {
        discovery_stop(TUNNEL_SCAN_DONE_STOPPED); // pairing_button_ended follows
        return true;
    }
    if (pairing.active && pairing.origin == PAIRING_FROM_BUTTON) {
        if (pairing.transport == TUNNEL_TRANSPORT_LE && pairing.handle != HCI_CON_HANDLE_INVALID) {
            sm_bonding_decline(pairing.handle);
        }
        printf("[pair] BOOTSEL held: cancelling\n");
        pairing_finish(TUNNEL_PAIR_CANCELLED);
        return true;
    }
    return false;
}

bool pairing_button_busy(void)
{
    return pairing_button_looking || (pairing.active && pairing.origin == PAIRING_FROM_BUTTON);
}

void pairing_button_found(uint8_t transport, uint8_t address_type, const uint8_t address[6])
{
    pairing_button_looking = false;
    (void)pairing_begin(transport, address_type, address, PAIRING_FROM_BUTTON, false);
}

void pairing_button_ended(uint8_t status)
{
    pairing_button_looking = false;
    switch (status) {
    case TUNNEL_SCAN_DONE_TIME_UP:
        printf("[pair] BOOTSEL: no device in pairing mode found\n");
        break;
    case TUNNEL_SCAN_DONE_RADIO_OFF:
        printf("[pair] BOOTSEL: stopped, Bluetooth went off\n");
        break;
    default:
        printf("[pair] BOOTSEL: stopped looking\n");
        break;
    }
}

// =============================================================================
// Public API: unknown devices
// =============================================================================

bool pairing_expects(const uint8_t address[6])
{
    return pairing_is(address) ||
           (pairing.active && memcmp(pairing.identity, address, BD_ADDR_LEN) == 0);
}

bool pairing_letting_go(const uint8_t address[6])
{
    return pairing_is(address) && pairing.letting_go;
}

bool pairing_unknown_may_ask(const uint8_t address[6])
{
    if (node_settings_unknown_devices() != TUNNEL_UNKNOWN_DEVICES_ASK ||
        !tunnel_node_service_present() || pairing.active) {
        return false;
    }
    // No room for another device: not asked about (it couldn't be paired).
    // A Classic device already let in has its link counted already.
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    if (!node_settings_device_allowed() &&
        hci_connection_for_bd_addr_and_type(target, BD_ADDR_TYPE_ACL) == NULL) {
        return false;
    }
    if (pairing_asked.active) {
        return pairing_asked_is(address); // one question at a time
    }
    return !pairing_asked.refused ||
           memcmp(pairing_asked.refused_address, address, BD_ADDR_LEN) != 0;
}

bool pairing_unknown_ask(const tunnel_unknown_device_t *device)
{
    if (!pairing_unknown_may_ask(device->address)) {
        return false;
    }
    if (pairing_asked.active) {
        return true; // this device, asked already
    }
    tunnel_unknown_device_t asking = *device;
    asking.seconds                 = TUNNEL_UNKNOWN_HOLD_SECONDS;
    size_t length = tunnel_unknown_device_encode(&asking, pairing_payload, sizeof pairing_payload);
    if (length == 0) {
        return false;
    }
    pairing_asked.active       = true;
    pairing_asked.transport    = device->transport;
    pairing_asked.address_type = device->address_type;
    memcpy(pairing_asked.address, device->address, BD_ADDR_LEN);
    btstack_run_loop_set_timer_handler(&pairing_asked.timer, &pairing_on_ask_timeout);
    btstack_run_loop_set_timer(&pairing_asked.timer, PAIRING_ASK_MS);
    btstack_run_loop_add_timer(&pairing_asked.timer);
    printf("[pair] %s (%s) isn't paired here and wants to connect; asking the owner\n",
           bd_addr_to_str(device->address),
           device->transport == TUNNEL_TRANSPORT_LE ? "le" : "classic");
    tunnel_node_send_message(TUNNEL_TYPE_UNKNOWN_DEVICE, pairing_payload, length);
    return true;
}

void pairing_unknown_gone(const uint8_t address[6])
{
    if (pairing_asked_is(address)) {
        btstack_run_loop_remove_timer(&pairing_asked.timer);
        pairing_asked.active = false;
        printf("[pair] %s left before the owner answered\n", bd_addr_to_str(address));
    }
}

// =============================================================================
// Public API: hooks
// =============================================================================

void pairing_scan_result(const tunnel_scan_result_t *result)
{
    size_t length = tunnel_scan_result_encode(result, pairing_payload, sizeof pairing_payload);
    if (length > 0) {
        tunnel_node_send_message(TUNNEL_TYPE_SCAN_RESULT, pairing_payload, length);
    }
}

void pairing_scan_done(uint8_t status)
{
    pairing_payload[0] = status;
    tunnel_node_send_message(TUNNEL_TYPE_SCAN_DONE, pairing_payload, 1);
}

void pairing_connected(const uint8_t address[6], hci_con_handle_t handle)
{
    if (!pairing_is(address)) {
        return;
    }
    pairing.handle = handle;
    pairing_progress(TUNNEL_PAIR_STEP_PAIRING);
}

void pairing_retrying(const uint8_t address[6])
{
    if (!pairing_is(address)) {
        return;
    }
    pairing.handle = HCI_CON_HANDLE_INVALID; // its end isn't the end of pairing
    pairing_progress(TUNNEL_PAIR_STEP_CONNECTING);
}

void pairing_secured(const uint8_t address[6])
{
    if (pairing_is(address)) {
        pairing_progress(TUNNEL_PAIR_STEP_READING);
    }
}

void pairing_failed(const uint8_t address[6], uint8_t hci_status)
{
    // While it waits to connect, what failed is an earlier attempt.
    if (pairing_is(address) && !pairing.letting_go) {
        pairing_finish(pairing_result_for(hci_status));
    }
}

bool pairing_prompt(const uint8_t address[6], hci_con_handle_t handle, uint8_t kind,
                    uint32_t passkey)
{
    bool ours = pairing_is(address) ||
                (pairing.active && handle != HCI_CON_HANDLE_INVALID && handle == pairing.handle);
    if (!ours || pairing.origin == PAIRING_FROM_BUTTON) {
        return false; // the button's pairing has nobody to ask: the caller answers
    }
    if (handle != HCI_CON_HANDLE_INVALID) {
        pairing.handle = handle;
    }
    // A shown passkey needs no answer, but the session waits longer while
    // the user types it.
    pairing.prompt = kind == TUNNEL_PROMPT_SHOW_PASSKEY ? 0 : kind;
    pairing_set_timer(PAIRING_PROMPT_TIMEOUT_MS);
    tunnel_pair_prompt_t prompt = {.kind = kind, .passkey = passkey};
    memcpy(prompt.address, pairing.address, BD_ADDR_LEN);
    size_t length = tunnel_pair_prompt_encode(&prompt, pairing_payload, sizeof pairing_payload);
    tunnel_node_send_message(TUNNEL_TYPE_PAIR_PROMPT, pairing_payload, length);
    return true;
}

static void pairing_on_new_bond_over(btstack_timer_source_t *timer)
{
    (void)timer;
    pairing_new_bond.valid = false;
}

void pairing_device_up(const uint8_t address[6])
{
    if (!pairing_is(address)) {
        return;
    }
    pairing_progress(TUNNEL_PAIR_STEP_CONNECTED);
    bool             le     = pairing.transport == TUNNEL_TRANSPORT_LE;
    hci_con_handle_t handle = pairing.handle;
    pairing_finish(TUNNEL_PAIR_OK);

    // The new bond, unasked, so the service can give it to the other nodes.
    // None for a Switch 2 controller, which doesn't bond.
    bond_record_t record;
    bool          found = le ? bonds_le_record(sm_le_device_index(handle), &record)
                             : bonds_classic_record(address, &record);
    if (found) {
        pairing_new_bond.valid     = true;
        pairing_new_bond.transport = le ? TUNNEL_TRANSPORT_LE : TUNNEL_TRANSPORT_CLASSIC;
        memcpy(pairing_new_bond.address, le ? record.as.le.address : record.as.classic.address,
               BD_ADDR_LEN);
        btstack_run_loop_remove_timer(&pairing_new_bond.timer);
        btstack_run_loop_set_timer_handler(&pairing_new_bond.timer, &pairing_on_new_bond_over);
        btstack_run_loop_set_timer(&pairing_new_bond.timer, PAIRING_NEW_BOND_MS);
        btstack_run_loop_add_timer(&pairing_new_bond.timer);
        pairing_send_bond(&record, NULL);
    }
    memset(&record, 0, sizeof record);
}
