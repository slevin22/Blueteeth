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
};

// =============================================================================
// State
// =============================================================================

typedef struct {
    bool                   active;
    uint8_t                transport;
    uint8_t                address_type;
    bd_addr_t              address;
    hci_con_handle_t       handle; // the link, once there is one
    uint8_t                prompt; // TUNNEL_PROMPT_* waiting for PAIR_INPUT, or 0
    btstack_timer_source_t timer;
} pairing_session_t;

static pairing_session_t                      pairing;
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
    if (status != TUNNEL_PAIR_OK) {
        pairing_drop_link();
    }
    pairing.active = false;
    pairing.prompt = 0;
    printf("[pair] %s: %s (%u)\n", bd_addr_to_str(pairing.address),
           status == TUNNEL_PAIR_OK ? "paired" : "not paired", (unsigned)status);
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

static void pairing_on_pair(const tunnel_pair_t *pair)
{
    if (pairing.active) {
        pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, pair->address, TUNNEL_PAIR_BUSY);
        return;
    }
    bool is_le = pair->transport == TUNNEL_TRANSPORT_LE;
    uint8_t status = TUNNEL_PAIR_OK;
    if (hci_get_state() != HCI_STATE_WORKING) {
        status = TUNNEL_PAIR_RADIO_OFF;
    } else if (!node_settings_device_allowed()) {
        status = TUNNEL_PAIR_TABLE_FULL; // the node holds its most devices
    } else if (!bonds_room_for(is_le, pair->address_type, pair->address)) {
        status = TUNNEL_PAIR_TABLE_FULL; // a new bond would push out another
    }
    if (status != TUNNEL_PAIR_OK) {
        pairing_send_address_status(TUNNEL_TYPE_PAIR_RESULT, pair->address, status);
        return;
    }
    discovery_stop(TUNNEL_SCAN_DONE_PAIRING);

    if (!pairing_registered) {
        pairing_registered                = true;
        pairing_hci_registration.callback = &pairing_on_hci_event;
        hci_add_event_handler(&pairing_hci_registration);
        btstack_run_loop_set_timer_handler(&pairing.timer, &pairing_on_timeout);
    }
    pairing.active       = true;
    pairing.transport    = pair->transport;
    pairing.address_type = is_le ? pair->address_type : 0;
    memcpy(pairing.address, pair->address, BD_ADDR_LEN);
    pairing.handle = HCI_CON_HANDLE_INVALID;
    pairing.prompt = 0;
    pairing_set_timer(PAIRING_TIMEOUT_MS);
    printf("[pair] the window pairs %s (%s)\n", bd_addr_to_str(pairing.address),
           is_le ? "le" : "classic");
    pairing_progress(TUNNEL_PAIR_STEP_CONNECTING);

    uint8_t started = is_le ? hid_le_pair(pairing.address_type, pairing.address)
                            : hid_classic_pair(pairing.address);
    if (started != ERROR_CODE_SUCCESS) {
        pairing_finish(pairing_result_for(started));
    }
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

// Drops every link to the device; returns how many there were.
static int pairing_drop_links(const uint8_t address[6])
{
    int dropped = 0;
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
            gap_disconnect(link->con_handle);
            dropped++;
        }
    }
    return dropped;
}

// DEV_DROP: "Reconnect Bluetooth" from the window. Drops the link and keeps
// the pairing, with no cooldown, so the device can reconnect at once (to
// this node or another). DEV_DISCONNECTED follows from the HID layer.
static void pairing_on_dev_drop(const uint8_t address[6])
{
    int dropped = pairing_drop_links(address);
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
    (void)pairing_drop_links(address);
    bool forgotten = bonds_forget(address);
    printf("[pair] %s: %s\n", bd_addr_to_str(address),
           forgotten ? "forgotten (from the window)" : "wasn't paired");
    pairing_send_address_status(TUNNEL_TYPE_BOND_DELETED, address,
                                forgotten ? TUNNEL_BOND_DELETED_OK : TUNNEL_BOND_NOT_PAIRED);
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
    } else {
        status = bonds_store(&record) == BONDS_STORED ? TUNNEL_BOND_PUSH_STORED
                                                       : TUNNEL_BOND_PUSH_FULL;
    }
    memset(&record, 0, sizeof record);
    pairing_send_address_status(TUNNEL_TYPE_BOND_PUSHED, address, status);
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

    default:
        return TUNNEL_ERROR_UNKNOWN_TYPE; // node → service types
    }
}

bool pairing_busy(void)
{
    return pairing.active;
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
    if (pairing_is(address)) {
        pairing_finish(pairing_result_for(hci_status));
    }
}

bool pairing_prompt(const uint8_t address[6], hci_con_handle_t handle, uint8_t kind,
                    uint32_t passkey)
{
    bool ours = pairing_is(address) ||
                (pairing.active && handle != HCI_CON_HANDLE_INVALID && handle == pairing.handle);
    if (!ours) {
        return false;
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
        pairing_send_bond(&record, NULL);
    }
    memset(&record, 0, sizeof record);
}
