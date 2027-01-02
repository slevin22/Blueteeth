/*
 * The stand-in for BTstack. See fake_btstack.h.
 */

#include "fake_btstack.h"

#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#include "ble/le_device_db_tlv.h"
#include "classic/btstack_link_key_db_tlv.h"
#include "rijndael.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    FAKE_LINKS     = 24,
    FAKE_TIMERS    = 32,
    FAKE_TAGS      = 96,
    FAKE_TAG_MAX   = 128,
    FAKE_HANDLERS  = 12,
    FAKE_EVENT_MAX = 64,
    FAKE_HIDS_CID  = 0x100, // added to a link's handle
};

typedef struct {
    bool     used;
    uint32_t tag;
    uint32_t size;
    uint8_t  data[FAKE_TAG_MAX];
} fake_tag_t;

static uint32_t                                fake_now;
static btstack_timer_source_t                 *fake_timers[FAKE_TIMERS];
static uint8_t                                 fake_role;
static int                                     fake_encryption_asked;
static bool                                    fake_twice;
static fake_tag_t                              fake_tags[FAKE_TAGS];
static hci_connection_t                        fake_pool[FAKE_LINKS];
static bool                                    fake_pool_used[FAKE_LINKS];
static int                                     fake_index[FAKE_LINKS];
static btstack_linked_list_t                   fake_links;
static hci_con_handle_t                        fake_next_handle;
static btstack_packet_callback_registration_t *fake_hci[FAKE_HANDLERS];
static btstack_packet_callback_registration_t *fake_sm[FAKE_HANDLERS];
static bool                                    fake_le_request; // BTstack's le_connecting_request
static bool                                    fake_le_cancelled;
static int                                     fake_sm_count;
static btstack_packet_handler_t                fake_hids_handler;
static const uint8_t                          *fake_hids_writing; // the report on its way
static btstack_packet_handler_t                fake_hid_handler;
static int (*fake_filter)(bd_addr_t address, hci_link_type_t type);
static const btstack_link_key_db_t *fake_keys;
static const fake_device_id_t      *fake_device_id; // what the device's Device ID record says
static bool                         fake_page_cancelled;
static uint8_t                      fake_first;
static int                          fake_yes, fake_no;
static bool                         fake_scan_active;
static int                          fake_timing_asks; // for another connection interval, and the last
static uint16_t                     fake_timing_interval, fake_timing_latency;
static enum { FAKE_IDLE, FAKE_ACTIVE, FAKE_STOPPING } fake_inquiry;

// BTstack's own SDP client, for its parser: only its queries are stand-ins.
#define sdp_client_query_uuid16            fake_real_query_uuid16
#define sdp_client_register_query_callback fake_real_register_query_callback
#include "classic/sdp_client.c"
#undef sdp_client_query_uuid16
#undef sdp_client_register_query_callback
uint8_t sdp_client_query_uuid16(btstack_packet_handler_t handler, bd_addr_t address, uint16_t uuid);
uint8_t sdp_client_register_query_callback(btstack_context_callback_registration_t *registration);

// =============================================================================
// Helpers
// =============================================================================

static void fake_emit(btstack_packet_callback_registration_t **handlers, uint8_t *event)
{
    for (int i = 0; i < FAKE_HANDLERS && handlers[i] != NULL; i++) {
        handlers[i]->callback(HCI_EVENT_PACKET, 0, event, FAKE_EVENT_MAX);
    }
}

static hci_connection_t *fake_link_add(const uint8_t *address, bd_addr_type_t type)
{
    for (int i = 0; i < FAKE_LINKS; i++) {
        if (!fake_pool_used[i]) {
            fake_pool_used[i]      = true;
            fake_index[i]          = -1;
            hci_connection_t *link = &fake_pool[i];
            memset(link, 0, sizeof *link);
            memcpy(link->address, address, BD_ADDR_LEN);
            link->address_type = type;
            link->con_handle   = HCI_CON_HANDLE_INVALID;
            btstack_linked_list_add(&fake_links, (btstack_linked_item_t *)link);
            return link;
        }
    }
    return NULL;
}

static void fake_link_free(hci_connection_t *link)
{
    btstack_linked_list_remove(&fake_links, (btstack_linked_item_t *)link);
    fake_pool_used[link - fake_pool] = false;
}

// The first attempt under way, newest first, as BTstack looks for it.
static hci_connection_t *fake_outgoing(bool classic)
{
    for (btstack_linked_item_t *it = fake_links; it != NULL; it = it->next) {
        hci_connection_t *link = (hci_connection_t *)it;
        if (link->state == SENT_CREATE_CONNECTION &&
            (link->address_type == BD_ADDR_TYPE_ACL) == classic) {
            return link;
        }
    }
    return NULL;
}

static void fake_emit_le_complete(const hci_connection_t *link, uint8_t status)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_META_GAP, 34, GAP_SUBEVENT_LE_CONNECTION_COMPLETE};
    event[3]                      = status;
    if (status == ERROR_CODE_SUCCESS) {
        little_endian_store_16(event, 4, link->con_handle);
        event[6] = HCI_ROLE_MASTER;
        event[7] = (uint8_t)link->address_type;
        reverse_bd_addr(link->address, &event[8]);
    }
    fake_emit(fake_hci, event);
}

static void fake_emit_classic_complete(const hci_connection_t *link)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_CONNECTION_COMPLETE, 11, ERROR_CODE_SUCCESS};
    little_endian_store_16(event, 3, link->con_handle);
    reverse_bd_addr(link->address, &event[5]);
    fake_emit(fake_hci, event);
}

// =============================================================================
// The store
// =============================================================================

static fake_tag_t *fake_tag(uint32_t tag, bool add)
{
    fake_tag_t *empty = NULL;
    for (int i = 0; i < FAKE_TAGS; i++) {
        if (fake_tags[i].used && fake_tags[i].tag == tag) {
            return &fake_tags[i];
        }
        if (!fake_tags[i].used && empty == NULL) {
            empty = &fake_tags[i];
        }
    }
    return add ? empty : NULL;
}

static int fake_reads;

static int fake_get_tag(void *context, uint32_t tag, uint8_t *buffer, uint32_t size)
{
    (void)context;
    fake_reads++;
    const fake_tag_t *found = fake_tag(tag, false);
    if (found == NULL) {
        return 0;
    }
    uint32_t copied = found->size < size ? found->size : size;
    memcpy(buffer, found->data, copied);
    return (int)copied;
}

static int fake_store_tag(void *context, uint32_t tag, const uint8_t *data, uint32_t size)
{
    (void)context;
    fake_tag_t *entry = fake_tag(tag, true);
    if (entry == NULL || size > FAKE_TAG_MAX) {
        return 1;
    }
    entry->used = true;
    entry->tag  = tag;
    entry->size = size;
    memcpy(entry->data, data, size);
    return 0;
}

static void fake_delete_tag(void *context, uint32_t tag)
{
    (void)context;
    fake_tag_t *found = fake_tag(tag, false);
    if (found != NULL) {
        found->used = false;
    }
}

static const btstack_tlv_t fake_tlv = {
    .get_tag = &fake_get_tag, .store_tag = &fake_store_tag, .delete_tag = &fake_delete_tag};

// =============================================================================
// The test's side
// =============================================================================

void fake_reset(void)
{
    // A module's own state is cleared as the radio going off and on does it.
    while (fake_links != NULL) {
        hci_connection_t *link = (hci_connection_t *)fake_links;
        if (link->con_handle != HCI_CON_HANDLE_INVALID) {
            fake_disconnects(link->con_handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
        } else {
            fake_link_free(link);
        }
    }
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(120000);
    memset(fake_tags, 0, sizeof fake_tags);
    btstack_tlv_set_instance(&fake_tlv, NULL);
    le_device_db_tlv_configure(&fake_tlv, NULL);
    fake_keys           = btstack_link_key_db_tlv_get_instance(&fake_tlv, NULL);
    fake_next_handle    = 0x40;
    fake_le_request     = false;
    fake_le_cancelled   = false;
    fake_page_cancelled = false;
    fake_first          = 0;
    fake_sm_count       = 0;
    fake_yes            = 0;
    fake_hids_writing   = NULL;
    fake_device_id      = NULL;
    fake_no             = 0;
    fake_inquiry        = FAKE_IDLE;
    fake_twice          = false;
    fake_radio_state(HCI_STATE_WORKING);
}

void fake_pass(uint32_t ms)
{
    uint32_t until = fake_now + ms;
    for (;;) {
        int next = -1;
        for (int i = 0; i < FAKE_TIMERS; i++) {
            if (fake_timers[i] != NULL && (int32_t)(fake_timers[i]->timeout - until) <= 0 &&
                (next < 0 || (int32_t)(fake_timers[i]->timeout - fake_timers[next]->timeout) < 0)) {
                next = i;
            }
        }
        if (next < 0) {
            break;
        }
        btstack_timer_source_t *timer = fake_timers[next];
        fake_timers[next]             = NULL;
        fake_now                      = timer->timeout;
        timer->process(timer);
    }
    fake_now = until;
}

void fake_radio_state(uint8_t state)
{
    uint8_t event[FAKE_EVENT_MAX] = {BTSTACK_EVENT_STATE, 1, state};
    fake_emit(fake_hci, event);
}

int fake_storage_reads(void)
{
    return fake_reads;
}

bool fake_timer_added_twice(void)
{
    return fake_twice;
}

bool fake_le_connecting(bd_addr_t address)
{
    const hci_connection_t *link = fake_outgoing(false);
    if (link == NULL || !fake_le_request) {
        return false;
    }
    memcpy(address, link->address, BD_ADDR_LEN);
    return true;
}

hci_con_handle_t fake_le_connects(void)
{
    hci_connection_t *link = fake_outgoing(false);
    fake_le_request        = false;
    link->state            = OPEN;
    link->con_handle       = fake_next_handle++;
    fake_emit_le_complete(link, ERROR_CODE_SUCCESS);
    return link->con_handle;
}

void fake_le_cancel_ends(void)
{
    fake_le_cancelled = false;
    if (fake_le_request) {
        return; // a new attempt is under way: BTstack keeps the old one's end, and its record
    }
    hci_connection_t *link = fake_outgoing(false);
    if (link != NULL) {
        fake_link_free(link);
    }
    fake_emit_le_complete(NULL, ERROR_CODE_UNKNOWN_CONNECTION_IDENTIFIER);
}

bool fake_le_was_cancelled(void)
{
    return fake_le_cancelled;
}

void fake_le_advertises(uint8_t address_type, const uint8_t address[6])
{
    uint8_t event[FAKE_EVENT_MAX] = {GAP_EVENT_ADVERTISING_REPORT, 10, 0, address_type};
    reverse_bd_addr(address, &event[4]);
    event[10] = (uint8_t)-50;
    fake_emit(fake_hci, event);
}

void fake_le_advertises_data(const uint8_t address[6], const uint8_t *data, uint8_t length)
{
    uint8_t event[FAKE_EVENT_MAX] = {GAP_EVENT_ADVERTISING_REPORT, (uint8_t)(10 + length)};
    reverse_bd_addr(address, &event[4]);
    event[10] = (uint8_t)-50;
    event[11] = length;
    memcpy(&event[12], data, length);
    fake_emit(fake_hci, event);
}

void fake_sm_set_index(hci_con_handle_t handle, int index)
{
    fake_index[hci_connection_for_handle(handle) - fake_pool] = index;
}

int fake_sm_requests(void)
{
    return fake_sm_count;
}

static void fake_sm_event(uint8_t type, hci_con_handle_t handle, uint8_t status)
{
    uint8_t event[FAKE_EVENT_MAX] = {type, 11};
    little_endian_store_16(event, 2, handle);
    event[11] = status;
    fake_emit(fake_sm, event);
}

void fake_sm_reencrypted(hci_con_handle_t handle, uint8_t status)
{
    fake_sm_event(SM_EVENT_REENCRYPTION_COMPLETE, handle, status);
}

void fake_sm_paired(hci_con_handle_t handle, uint8_t status)
{
    fake_sm_event(SM_EVENT_PAIRING_COMPLETE, handle, status);
}

void fake_sm_stores_bond(uint8_t address_type, const uint8_t address[6])
{
    bd_addr_t identity;
    sm_key_t  irk = {0};
    memcpy(identity, address, BD_ADDR_LEN);
    le_device_db_add(address_type, identity, irk);
    fake_sm_event(SM_EVENT_IDENTITY_CREATED, HCI_CON_HANDLE_INVALID, 0);
}

void fake_hids_connected(hci_con_handle_t handle, uint8_t status)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_GATTSERVICE_META, 6,
                                     GATTSERVICE_SUBEVENT_HID_SERVICE_CONNECTED};
    little_endian_store_16(event, 3, (uint16_t)(FAKE_HIDS_CID + handle));
    event[5] = status;
    event[7] = 1;
    fake_hids_handler(HCI_EVENT_PACKET, 0, event, sizeof event);
}

void fake_hids_input(hci_con_handle_t handle)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_GATTSERVICE_META, 8, GATTSERVICE_SUBEVENT_HID_REPORT};
    little_endian_store_16(event, 3, (uint16_t)(FAKE_HIDS_CID + handle));
    event[7] = 1; // one byte
    fake_hids_handler(HCI_EVENT_GATTSERVICE_META, 0, event, sizeof event);
}

void fake_le_timing(hci_con_handle_t handle, uint8_t status, uint16_t interval, uint16_t latency)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_LE_META, 10,
                                     HCI_SUBEVENT_LE_CONNECTION_UPDATE_COMPLETE, status};
    little_endian_store_16(event, 4, handle);
    little_endian_store_16(event, 6, interval);
    little_endian_store_16(event, 8, latency);
    little_endian_store_16(event, 10, 200);
    fake_emit(fake_hci, event);
}

int fake_hids_written(hci_con_handle_t handle)
{
    if (fake_hids_writing == NULL) {
        return -1;
    }
    int first         = fake_hids_writing[0]; // as it is only now: nobody may change it before
    fake_hids_writing = NULL;
    uint8_t event[9]  = {HCI_EVENT_GATTSERVICE_META, 7, GATTSERVICE_SUBEVENT_HID_REPORT_WRITTEN};
    little_endian_store_16(event, 3, (uint16_t)(FAKE_HIDS_CID + handle));
    fake_hids_handler(HCI_EVENT_PACKET, 0, event, sizeof event);
    return first;
}

// One at a time, as BTstack's.
uint8_t hids_host_send_write_report(uint16_t cid, uint8_t id, hid_report_type_t type,
                                    const uint8_t *report, uint8_t length)
{
    (void)cid;
    (void)id;
    (void)type;
    (void)length;
    if (fake_hids_writing != NULL) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    fake_hids_writing = report;
    return ERROR_CODE_SUCCESS;
}

bool fake_classic_connecting(bd_addr_t address)
{
    const hci_connection_t *link = fake_outgoing(true);
    if (link == NULL) {
        return false;
    }
    memcpy(address, link->address, BD_ADDR_LEN);
    return true;
}

bool fake_classic_cancelled(void)
{
    return fake_page_cancelled;
}

hci_con_handle_t fake_classic_connects(void)
{
    hci_connection_t *link = fake_outgoing(true);
    link->state            = OPEN;
    link->con_handle       = fake_next_handle++;
    fake_emit_classic_complete(link);
    return link->con_handle;
}

bool fake_classic_requests(const uint8_t address[6])
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    return fake_filter(target, HCI_LINK_TYPE_ACL) != 0;
}

hci_con_handle_t fake_classic_comes_in(const uint8_t address[6])
{
    if (!fake_classic_requests(address)) {
        return HCI_CON_HANDLE_INVALID;
    }
    hci_connection_t *link = fake_link_add(address, BD_ADDR_TYPE_ACL);
    link->state            = OPEN;
    link->con_handle       = fake_next_handle++;
    fake_emit_classic_complete(link);
    return link->con_handle;
}

void fake_classic_asks_to_pair(const uint8_t address[6])
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_USER_CONFIRMATION_REQUEST, 10};
    reverse_bd_addr(address, &event[2]);
    fake_emit(fake_hci, event);
}

int fake_classic_accepted(void)
{
    return fake_yes;
}

int fake_classic_refused(void)
{
    return fake_no;
}

static void fake_hid_event(uint8_t subevent, uint16_t cid, const hci_connection_t *link)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_HID_META, 13, subevent};
    little_endian_store_16(event, 3, cid);
    if (link != NULL) {
        reverse_bd_addr(link->address, &event[6]);
        little_endian_store_16(event, 12, link->con_handle);
        event[14] = 1;
    }
    fake_hid_handler(HCI_EVENT_PACKET, 0, event, sizeof event);
}

void fake_hid_opens(hci_con_handle_t handle, uint16_t cid)
{
    fake_hid_event(HID_SUBEVENT_CONNECTION_OPENED, cid, hci_connection_for_handle(handle));
    fake_hid_event(HID_SUBEVENT_DESCRIPTOR_AVAILABLE, cid, NULL);
}

void fake_hid_closes(uint16_t cid)
{
    fake_hid_event(HID_SUBEVENT_CONNECTION_CLOSED, cid, NULL);
}

void fake_name_arrives(const uint8_t address[6], const char *name)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_REMOTE_NAME_REQUEST_COMPLETE, 255};
    reverse_bd_addr(address, &event[3]);
    snprintf((char *)&event[9], sizeof event - 9, "%s", name);
    fake_emit(fake_hci, event);
}

bool fake_is_dropping(hci_con_handle_t handle)
{
    const hci_connection_t *link = hci_connection_for_handle(handle);
    return link != NULL && link->state == SEND_DISCONNECT;
}

void fake_disconnects(hci_con_handle_t handle, uint8_t reason)
{
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_DISCONNECTION_COMPLETE, 4};
    little_endian_store_16(event, 3, handle);
    event[5]               = reason;
    hci_connection_t *link = hci_connection_for_handle(handle);
    if (link != NULL) {
        link->state = RECEIVED_DISCONNECTION_COMPLETE;
    }
    fake_emit(fake_hci, event);
    if (link != NULL) {
        fake_link_free(link);
    }
}

bool fake_inquiring(void)
{
    return fake_inquiry == FAKE_ACTIVE;
}

void fake_inquiry_ends(void)
{
    uint8_t event[FAKE_EVENT_MAX] = {GAP_EVENT_INQUIRY_COMPLETE, 1, 0};
    fake_inquiry                  = FAKE_IDLE;
    fake_emit(fake_hci, event);
}

// =============================================================================
// BTstack: run loop
// =============================================================================

uint32_t btstack_run_loop_get_time_ms(void)
{
    return fake_now;
}

void btstack_run_loop_set_timer(btstack_timer_source_t *timer, uint32_t ms)
{
    timer->timeout = fake_now + ms;
}

void btstack_run_loop_set_timer_handler(btstack_timer_source_t *timer,
                                        void (*process)(btstack_timer_source_t *))
{
    timer->process = process;
}

void btstack_run_loop_set_timer_context(btstack_timer_source_t *timer, void *context)
{
    timer->context = context;
}

void *btstack_run_loop_get_timer_context(btstack_timer_source_t *timer)
{
    return timer->context;
}

void btstack_run_loop_add_timer(btstack_timer_source_t *timer)
{
    int empty = -1;
    for (int i = 0; i < FAKE_TIMERS; i++) {
        if (fake_timers[i] == timer) {
            fake_twice = true;
            return;
        }
        if (fake_timers[i] == NULL) {
            empty = i;
        }
    }
    fake_timers[empty] = timer;
}

int btstack_run_loop_remove_timer(btstack_timer_source_t *timer)
{
    for (int i = 0; i < FAKE_TIMERS; i++) {
        if (fake_timers[i] == timer) {
            fake_timers[i] = NULL;
            return 1;
        }
    }
    return 0;
}

// =============================================================================
// BTstack: HCI and GAP
// =============================================================================

const hci_cmd_t hci_create_connection_cancel = {0x0408, "B"};
const hci_cmd_t hci_le_set_random_address = {HCI_OPCODE_HCI_LE_SET_RANDOM_ADDRESS, "B"};
const hci_cmd_t hci_le_set_advertising_parameters = {HCI_OPCODE_HCI_LE_SET_ADVERTISING_PARAMETERS, "22111B11"};
const hci_cmd_t hci_le_set_advertising_data = {HCI_OPCODE_HCI_LE_SET_ADVERTISING_DATA, "1A"};
const hci_cmd_t hci_le_set_scan_response_data = {HCI_OPCODE_HCI_LE_SET_SCAN_RESPONSE_DATA, "1A"};
const hci_cmd_t hci_le_set_advertise_enable = {HCI_OPCODE_HCI_LE_SET_ADVERTISE_ENABLE, "1"};

void hci_add_event_handler(btstack_packet_callback_registration_t *registration)
{
    int i = 0;
    while (fake_hci[i] != NULL) {
        if (fake_hci[i] == registration) {
            return; // as BTstack's list does
        }
        i++;
    }
    fake_hci[i] = registration;
}

HCI_STATE hci_get_state(void)
{
    return HCI_STATE_WORKING;
}

bool hci_can_send_command_packet_now(void)
{
    return true;
}

// A radio that takes a random address only while it doesn't scan, and (as before Bluetooth 5) no fast
// advertisement that can't be connected to.
static fake_advertising_t fake_advertising;
static bool               fake_scanning;

bool fake_le_scans(void)
{
    return fake_scanning;
}

const fake_advertising_t *fake_advertises(void)
{
    return &fake_advertising;
}

static void fake_advertising_command(uint16_t opcode, va_list args)
{
    uint8_t status = ERROR_CODE_SUCCESS;
    if (opcode == HCI_OPCODE_HCI_LE_SET_RANDOM_ADDRESS) {
        if (fake_scanning) {
            fake_advertising.while_scanning++;
            status = ERROR_CODE_COMMAND_DISALLOWED;
        } else {
            memcpy(fake_advertising.address, va_arg(args, uint8_t *), BD_ADDR_LEN);
        }
    } else if (opcode == HCI_OPCODE_HCI_LE_SET_ADVERTISING_PARAMETERS) {
        int least = va_arg(args, int);
        (void)va_arg(args, int);
        fake_advertising.type         = (uint8_t)va_arg(args, int);
        fake_advertising.address_type = (uint8_t)va_arg(args, int);
        status = least < 0xA0 ? ERROR_CODE_INVALID_HCI_COMMAND_PARAMETERS : ERROR_CODE_SUCCESS;
    } else if (opcode == HCI_OPCODE_HCI_LE_SET_ADVERTISING_DATA) {
        fake_advertising.length = (uint8_t)va_arg(args, int);
        memcpy(fake_advertising.data, va_arg(args, uint8_t *), sizeof fake_advertising.data);
    } else if (opcode == HCI_OPCODE_HCI_LE_SET_ADVERTISE_ENABLE) {
        fake_advertising.on = va_arg(args, int) != 0;
        fake_advertising.starts += fake_advertising.on;
    }
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_COMMAND_COMPLETE, 4, 1};
    little_endian_store_16(event, 3, opcode);
    event[5] = status;
    fake_emit(fake_hci, event);
}

uint8_t fake_sound_first(void)
{
    return fake_first;
}

uint8_t hci_send_cmd(const hci_cmd_t *command, ...)
{
    if (command->opcode == HCI_OPCODE(0x3f, 0x57)) { // Broadcom's: a link before the others
        va_list args;
        va_start(args, command);
        bool known = hci_connection_for_handle((hci_con_handle_t)va_arg(args, int)) != NULL;
        fake_first = known ? (uint8_t)va_arg(args, int) : 0;
        va_end(args);
    }
    if (command->opcode >= HCI_OPCODE_HCI_LE_SET_RANDOM_ADDRESS &&
        command->opcode <= HCI_OPCODE_HCI_LE_SET_ADVERTISE_ENABLE) {
        va_list args;
        va_start(args, command);
        fake_advertising_command(command->opcode, args);
        va_end(args);
    }
    if (command == &hci_create_connection_cancel) {
        fake_page_cancelled    = true;
        hci_connection_t *link = fake_outgoing(true);
        if (link != NULL) {
            fake_link_free(link);
        }
    }
    return 0;
}

// =============================================================================
// BTstack: a TV box
// =============================================================================

static bool    fake_random_named;
static int     fake_notified;
static uint8_t fake_notification[32];
static int     fake_declined;

static btstack_context_callback_registration_t *fake_can_send;

// BTstack stops its own scan for this.
void hci_le_random_address_set(const bd_addr_t address)
{
    bool scanning = fake_scanning;
    fake_scanning = false;
    hci_send_cmd(&hci_le_set_random_address, address);
    fake_scanning = scanning;
}

void hci_le_set_own_address_type(uint8_t type)
{
    fake_random_named = type == BD_ADDR_TYPE_LE_RANDOM;
}

bool fake_names_random_address(void)
{
    return fake_random_named;
}

int fake_sm_declined(void)
{
    return fake_declined;
}

void sm_bonding_decline(hci_con_handle_t handle)
{
    (void)handle;
    fake_declined++;
}

void btstack_crypto_random_generate(btstack_crypto_random_t *request, uint8_t *buffer, uint16_t size,
                                    void (*callback)(void *), void *context)
{
    static uint8_t next = 1;
    (void)request;
    memset(buffer, next++, size);
    callback(context);
}

void btstack_crypto_aes128_cmac_generator(btstack_crypto_aes128_cmac_t *request, const uint8_t *key, uint16_t size,
                                          uint8_t (*get)(uint16_t), uint8_t *hash, void (*callback)(void *),
                                          void *context)
{
    (void)request, (void)key, (void)size, (void)get, (void)hash, (void)callback, (void)context;
}

void att_server_init(uint8_t const *db, att_read_callback_t read, att_write_callback_t write)
{
    att_set_db(db);
    att_set_read_callback(read);
    att_set_write_callback(write);
}

uint8_t att_server_register_can_send_now_callback(btstack_context_callback_registration_t *registration,
                                                  hci_con_handle_t handle)
{
    (void)handle;
    if (fake_can_send == NULL) {
        fake_can_send = registration;
        while (fake_can_send != NULL) {
            btstack_context_callback_registration_t *now = fake_can_send;
            fake_can_send                                = NULL;
            now->callback(now->context);
        }
    }
    return ERROR_CODE_SUCCESS;
}

uint8_t att_server_notify(hci_con_handle_t handle, uint16_t attribute, const uint8_t *value, uint16_t length)
{
    (void)handle, (void)attribute;
    fake_notified++;
    memcpy(fake_notification, value, length);
    return ERROR_CODE_SUCCESS;
}

int fake_box_notified(void)
{
    return fake_notified;
}

const uint8_t *fake_box_last(void)
{
    return fake_notification;
}

int gap_request_connection_parameter_update(hci_con_handle_t handle, uint16_t min, uint16_t max, uint16_t latency,
                                            uint16_t timeout)
{
    (void)handle, (void)min, (void)max, (void)latency, (void)timeout;
    return 0;
}

hci_con_handle_t fake_box_connects(const uint8_t address[6])
{
    hci_connection_t *link        = fake_link_add(address, BD_ADDR_TYPE_LE_PUBLIC);
    link->state                   = OPEN;
    link->con_handle              = fake_next_handle++;
    fake_advertising.on           = false;
    uint8_t event[FAKE_EVENT_MAX] = {HCI_EVENT_META_GAP, 34, GAP_SUBEVENT_LE_CONNECTION_COMPLETE};
    little_endian_store_16(event, 4, link->con_handle);
    event[6] = HCI_ROLE_SLAVE;
    reverse_bd_addr(address, &event[8]);
    fake_emit(fake_hci, event);
    return link->con_handle;
}

void fake_sm_asks(uint8_t type, hci_con_handle_t handle)
{
    fake_sm_event(type, handle, 0);
}

// Its bond is stored under its identity, and the event says which.
void fake_box_bonds(hci_con_handle_t handle, const uint8_t address[6])
{
    uint8_t   event[FAKE_EVENT_MAX] = {SM_EVENT_IDENTITY_CREATED, 20};
    bd_addr_t identity;
    sm_key_t  irk = {7};
    memcpy(identity, address, BD_ADDR_LEN);
    le_device_db_add(BD_ADDR_TYPE_LE_PUBLIC, identity, irk);
    little_endian_store_16(event, 2, handle);
    reverse_bd_addr(address, &event[5]);
    reverse_bd_addr(address, &event[12]);
    fake_emit(fake_sm, event);
}

hci_connection_t *hci_connection_for_handle(hci_con_handle_t handle)
{
    for (btstack_linked_item_t *it = fake_links; it != NULL; it = it->next) {
        if (((hci_connection_t *)it)->con_handle == handle) {
            return (hci_connection_t *)it;
        }
    }
    return NULL;
}

hci_connection_t *hci_connection_for_bd_addr_and_type(const bd_addr_t address, bd_addr_type_t type)
{
    for (btstack_linked_item_t *it = fake_links; it != NULL; it = it->next) {
        hci_connection_t *link = (hci_connection_t *)it;
        if (link->address_type == type && memcmp(link->address, address, BD_ADDR_LEN) == 0) {
            return link;
        }
    }
    return NULL;
}

void hci_connections_get_iterator(btstack_linked_list_iterator_t *it)
{
    btstack_linked_list_iterator_init(it, &fake_links);
}

uint8_t gap_disconnect(hci_con_handle_t handle)
{
    hci_connection_t *link = hci_connection_for_handle(handle);
    if (link == NULL) {
        fake_disconnects(handle, 0);
        return ERROR_CODE_SUCCESS;
    }
    if (link->state == SEND_DISCONNECT) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    if (link->state == OPEN) {
        link->state = SEND_DISCONNECT;
    }
    return ERROR_CODE_SUCCESS;
}

uint8_t gap_connect(const bd_addr_t address, bd_addr_type_t type)
{
    if (fake_le_request || hci_connection_for_bd_addr_and_type(address, type) != NULL) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    fake_link_add(address, type)->state = SENT_CREATE_CONNECTION;
    fake_le_request                     = true;
    return ERROR_CODE_SUCCESS;
}

uint8_t gap_connect_cancel(void)
{
    fake_le_cancelled = fake_le_request;
    fake_le_request   = false;
    return ERROR_CODE_SUCCESS;
}

int gap_inquiry_start(uint8_t units)
{
    (void)units;
    if (fake_inquiry != FAKE_IDLE) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    fake_inquiry = FAKE_ACTIVE;
    return ERROR_CODE_SUCCESS;
}

int gap_inquiry_stop(void)
{
    if (fake_inquiry != FAKE_ACTIVE) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    fake_inquiry = FAKE_STOPPING;
    return ERROR_CODE_SUCCESS;
}

void gap_register_classic_connection_filter(int (*filter)(bd_addr_t address, hci_link_type_t type))
{
    fake_filter = filter;
}

int gap_ssp_confirmation_response(const bd_addr_t address)
{
    (void)address;
    fake_yes++;
    return 0;
}

int gap_ssp_confirmation_negative(const bd_addr_t address)
{
    (void)address;
    fake_no++;
    return 0;
}

void gap_local_bd_addr(bd_addr_t address)
{
    static const bd_addr_t local = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1};
    memcpy(address, local, BD_ADDR_LEN);
}

bool gap_get_link_key_for_bd_addr(bd_addr_t address, link_key_t key, link_key_type_t *type)
{
    return fake_keys->get_link_key(address, key, type) != 0;
}

void gap_store_link_key_for_bd_addr(bd_addr_t address, link_key_t key, link_key_type_t type)
{
    fake_keys->put_link_key(address, key, type);
}

void gap_drop_link_key_for_bd_addr(bd_addr_t address)
{
    fake_keys->delete_link_key(address);
}

int gap_link_key_iterator_init(btstack_link_key_iterator_t *it)
{
    return fake_keys->iterator_init(it);
}

int gap_link_key_iterator_get_next(btstack_link_key_iterator_t *it, bd_addr_t address,
                                   link_key_t key, link_key_type_t *type)
{
    return fake_keys->iterator_get_next(it, address, key, type);
}

void gap_link_key_iterator_done(btstack_link_key_iterator_t *it)
{
    fake_keys->iterator_done(it);
}

// =============================================================================
// BTstack: Security Manager and crypto
// =============================================================================

void sm_add_event_handler(btstack_packet_callback_registration_t *registration)
{
    int i = 0;
    while (fake_sm[i] != NULL) {
        i++;
    }
    fake_sm[i] = registration;
}

int sm_le_device_index(hci_con_handle_t handle)
{
    const hci_connection_t *link = hci_connection_for_handle(handle);
    return link == NULL ? -1 : fake_index[link - fake_pool];
}

void sm_request_pairing(hci_con_handle_t handle)
{
    (void)handle;
    fake_sm_count++;
}

void btstack_aes128_calc(const uint8_t *key, const uint8_t *in, uint8_t *out)
{
    uint32_t rk[RKLENGTH(128)];
    rijndaelEncrypt(rk, rijndaelSetupEncrypt(rk, key, 128), in, out);
}

// =============================================================================
// BTstack: HID, SDP and GATT
// =============================================================================

uint8_t hids_host_connect(hci_con_handle_t handle, btstack_packet_handler_t handler,
                            hid_protocol_mode_t mode, uint16_t *cid)
{
    (void)mode;
    fake_hids_handler = handler;
    *cid              = (uint16_t)(FAKE_HIDS_CID + handle);
    return ERROR_CODE_SUCCESS;
}

static const uint8_t  fake_gamepad[]         = {0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0};
static const uint8_t *fake_descriptor        = fake_gamepad;
static uint16_t       fake_descriptor_length = sizeof fake_gamepad;

const uint8_t *hids_host_descriptor_storage_get_descriptor_data(uint16_t cid, uint8_t service)
{
    (void)cid, (void)service;
    return fake_descriptor;
}

uint16_t hids_host_descriptor_storage_get_descriptor_len(uint16_t cid, uint8_t service)
{
    (void)cid, (void)service;
    return fake_descriptor_length;
}

const uint8_t *hid_descriptor_storage_get_descriptor_data(uint16_t cid)
{
    (void)cid;
    return fake_descriptor;
}

uint16_t hid_descriptor_storage_get_descriptor_len(uint16_t cid)
{
    (void)cid;
    return fake_descriptor_length;
}

void hid_host_register_packet_handler(btstack_packet_handler_t handler)
{
    fake_hid_handler = handler;
}

uint8_t hid_host_connect(bd_addr_t address, hid_protocol_mode_t mode, uint16_t *cid)
{
    (void)mode;
    if (hci_connection_for_bd_addr_and_type(address, BD_ADDR_TYPE_ACL) != NULL) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    fake_link_add(address, BD_ADDR_TYPE_ACL)->state = SENT_CREATE_CONNECTION;
    *cid                                            = 1;
    return ERROR_CODE_SUCCESS;
}

void fake_classic_device_id(const fake_device_id_t *device_id)
{
    fake_device_id = device_id;
}

// The Device ID record as a device sends it (Device ID profile 1.3 §5), if the
// test gave one. Without: no Device ID record, and the modules go on without
// it, as without a Device Information Service or a name to read.
uint8_t sdp_client_register_query_callback(btstack_context_callback_registration_t *registration)
{
    if (fake_device_id == NULL) {
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
    registration->callback(registration->context);
    return ERROR_CODE_SUCCESS;
}

uint8_t sdp_client_query_uuid16(btstack_packet_handler_t handler, bd_addr_t address, uint16_t uuid)
{
    (void)address, (void)uuid;
#define FAKE_UINT16(value) DE_UINT << 3 | DE_SIZE_16, (uint8_t)((value) >> 8), (uint8_t)(value)
    uint8_t lists[] = {
        DE_DES << 3 | DE_SIZE_VAR_8, 39, // the records found: one
        DE_DES << 3 | DE_SIZE_VAR_8, 37, // its attributes
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_SPECIFICATION_ID), FAKE_UINT16(0x0103),
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_VENDOR_ID), FAKE_UINT16(fake_device_id->vendor),
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_PRODUCT_ID), FAKE_UINT16(fake_device_id->product),
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_VERSION), FAKE_UINT16(fake_device_id->version),
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_PRIMARY_RECORD), DE_BOOL << 3 | DE_SIZE_8, 1,
        FAKE_UINT16(BLUETOOTH_ATTRIBUTE_VENDOR_ID_SOURCE), FAKE_UINT16(fake_device_id->source),
    };
    lists[1] = sizeof lists - 2;
    lists[3] = sizeof lists - 4;
    // BTstack's own parser makes the events, as on a node.
    sdp_parser_init(handler);
    sdp_parser_handle_chunk(lists, sizeof lists);
    sdp_parser_handle_done(ERROR_CODE_SUCCESS);
    return ERROR_CODE_SUCCESS;
}

// clang-format off
// Only for BTstack's own SDP queries, which aren't run.
uint8_t  l2cap_create_channel(btstack_packet_handler_t h, bd_addr_t a, uint16_t p, uint16_t m, uint16_t *c) { (void)h, (void)a, (void)p, (void)m, (void)c; return ERROR_CODE_COMMAND_DISALLOWED; }
uint8_t  l2cap_disconnect(uint16_t c) { (void)c; return 0; }
uint8_t  l2cap_request_can_send_now_event(uint16_t c) { (void)c; return 0; }
void     l2cap_reserve_packet_buffer(void) {}
uint8_t *l2cap_get_outgoing_buffer(void) { return NULL; }
uint8_t  l2cap_send_prepared(uint16_t c, uint16_t n) { (void)c, (void)n; return 0; }
uint16_t l2cap_max_mtu(void) { return 0xFFFF; }
// clang-format on

uint8_t device_information_service_client_query(hci_con_handle_t         handle,
                                                btstack_packet_handler_t handler)
{
    (void)handle, (void)handler;
    return ERROR_CODE_COMMAND_DISALLOWED;
}

uint8_t gatt_client_read_value_of_characteristics_by_uuid16(btstack_packet_handler_t handler,
                                                            hci_con_handle_t handle, uint16_t start,
                                                            uint16_t end, uint16_t uuid16)
{
    (void)handler, (void)handle, (void)start, (void)end, (void)uuid16;
    return ERROR_CODE_COMMAND_DISALLOWED;
}

// =============================================================================
// Calls the tests don't look at
// =============================================================================

// clang-format off
void    hci_dump_log(int level, const char *format, ...) { (void)level, (void)format; }
void    hci_set_inquiry_mode(inquiry_mode_t mode) { (void)mode; }
void    hci_set_master_slave_policy(uint8_t policy) { fake_role = policy; }
uint8_t fake_classic_role(void) { return fake_role; }
int     fake_classic_encryption_asked(void) { return fake_encryption_asked; }
void    gap_request_security_level(hci_con_handle_t h, gap_security_level_t l) { (void)h, (void)l; fake_encryption_asked++; }
void    gap_connectable_control(uint8_t on) { (void)on; }
void    gap_delete_all_link_keys(void) {}
int     gap_pin_code_negative(bd_addr_t a) { (void)a; return 0; }
int     gap_pin_code_response(const bd_addr_t a, const char *pin) { (void)a, (void)pin; return 0; }
int     gap_pin_code_response_binary(const bd_addr_t a, const uint8_t *pin, uint8_t n) { (void)a, (void)pin, (void)n; return 0; }
int     gap_read_rssi(hci_con_handle_t handle) { (void)handle; return 1; }
int     gap_remote_name_request(const bd_addr_t a, uint8_t mode, uint16_t offset) { (void)a, (void)mode, (void)offset; return 0; }
void    gap_set_default_link_policy_settings(uint16_t settings) { (void)settings; }
uint8_t gap_set_scan_params(uint8_t t, uint16_t i, uint16_t w, uint8_t f) { (void)i, (void)w, (void)f; fake_scan_active = t == 1; return 0; }
int     gap_ssp_passkey_negative(const bd_addr_t a) { (void)a; return 0; }
int     gap_ssp_passkey_response(const bd_addr_t a, uint32_t p) { (void)a, (void)p; return 0; }
void    gap_ssp_set_authentication_requirement(int r) { (void)r; }
void    gap_ssp_set_auto_accept(int on) { (void)on; }
void    gap_ssp_set_io_capability(int c) { (void)c; }
void    gap_start_scan(void) { fake_scanning = true; }
void    gap_stop_scan(void) { fake_scanning = false; }
int     gap_update_connection_parameters(hci_con_handle_t h, uint16_t a, uint16_t b, uint16_t c, uint16_t d) { (void)h, (void)b, (void)d; fake_timing_asks++; fake_timing_interval = a; fake_timing_latency = c; return 0; }
bool    fake_le_scans_actively(void) { return fake_scan_active; }
int     fake_le_timing_asked(uint16_t *interval, uint16_t *latency) { *interval = fake_timing_interval; *latency = fake_timing_latency; return fake_timing_asks; }
void    fake_hids_descriptor(const uint8_t *descriptor, uint16_t length) { fake_descriptor = descriptor; fake_descriptor_length = length; }
void    device_information_service_client_init(void) {}
void    hids_host_init(uint8_t *storage, uint16_t size) { (void)storage, (void)size; }
void    gap_set_security_level(gap_security_level_t l) { (void)l; }
void    gap_set_required_encryption_key_size(uint8_t n) { (void)n; }
void    sm_set_secure_connections_only_mode(bool on) { (void)on; }
void    sm_set_encryption_key_size_range(uint8_t least, uint8_t most) { (void)least, (void)most; }
void    hid_host_init(uint8_t *storage, uint16_t size) { (void)storage, (void)size; }
// BTstack's own service list server runs here (classic/sdp_server.c): a device
// opens its channel and asks, as one that reconnects does.
enum { FAKE_SDP_CHANNEL = 0x41 };
static btstack_packet_handler_t fake_sdp_server;
static bool                     fake_sdp_accepted;
static uint8_t                  fake_sdp_answer[256];
static uint16_t                 fake_sdp_answer_size;
static service_record_item_t    fake_service_record;
service_record_item_t *btstack_memory_service_record_item_get(void) { return &fake_service_record; }
void     btstack_memory_service_record_item_free(service_record_item_t *item) { (void)item; }
uint16_t l2cap_get_remote_mtu_for_local_cid(uint16_t c) { (void)c; return 672; }
void     l2cap_accept_connection(uint16_t c) { fake_sdp_accepted = c == FAKE_SDP_CHANNEL; }
void     l2cap_decline_connection(uint16_t c) { (void)c; }
uint8_t  l2cap_register_service(btstack_packet_handler_t handler, uint16_t psm, uint16_t mtu, gap_security_level_t level)
{
    (void)mtu;
    if (psm == BLUETOOTH_PSM_SDP && level == LEVEL_0) {
        fake_sdp_server = handler;
    }
    return 0;
}
uint8_t l2cap_send(uint16_t c, const uint8_t *data, uint16_t size)
{
    if (c == FAKE_SDP_CHANNEL && size <= sizeof fake_sdp_answer) {
        memcpy(fake_sdp_answer, data, size);
        fake_sdp_answer_size = size;
    }
    return 0;
}
const uint8_t *fake_asks_service_list(const uint8_t *request, uint16_t size, uint16_t *answer_size)
{
    fake_sdp_answer_size = 0;
    fake_sdp_accepted    = false;
    *answer_size         = 0;
    if (fake_sdp_server == NULL) {
        return NULL; // refused: not known there
    }
    uint8_t incoming[16] = {L2CAP_EVENT_INCOMING_CONNECTION, 14};
    uint8_t can_send[4]  = {L2CAP_EVENT_CAN_SEND_NOW, 2};
    uint8_t closed[4]    = {L2CAP_EVENT_CHANNEL_CLOSED, 2};
    uint8_t asked[64];
    memcpy(asked, request, size);
    fake_sdp_server(HCI_EVENT_PACKET, FAKE_SDP_CHANNEL, incoming, sizeof incoming);
    if (!fake_sdp_accepted) {
        return NULL;
    }
    fake_sdp_server(L2CAP_DATA_PACKET, FAKE_SDP_CHANNEL, asked, size);
    fake_sdp_server(HCI_EVENT_PACKET, FAKE_SDP_CHANNEL, can_send, sizeof can_send);
    fake_sdp_server(HCI_EVENT_PACKET, FAKE_SDP_CHANNEL, closed, sizeof closed);
    *answer_size = fake_sdp_answer_size;
    return fake_sdp_answer;
}
uint8_t hid_host_accept_connection(uint16_t cid, hid_protocol_mode_t mode) { (void)cid, (void)mode; return 0; }
uint8_t hid_host_send_get_report(uint16_t c, hid_report_type_t t, uint16_t i) { (void)c, (void)t, (void)i; return 0; }
uint8_t hid_host_send_report(uint16_t c, uint16_t i, const uint8_t *r, uint16_t n) { (void)c, (void)i, (void)r, (void)n; return 0; }
uint8_t hid_host_send_set_report(uint16_t c, hid_report_type_t t, uint16_t i, const uint8_t *r, uint8_t n) { (void)c, (void)t, (void)i, (void)r, (void)n; return 0; }
void    sm_set_io_capabilities(io_capability_t c) { (void)c; }
void    sm_just_works_confirm(hci_con_handle_t h) { (void)h; }
void    sm_numeric_comparison_confirm(hci_con_handle_t h) { (void)h; }
void    sm_passkey_input(hci_con_handle_t h, uint32_t p) { (void)h, (void)p; }
int     sm_address_resolution_lookup(uint8_t t, bd_addr_t a) { (void)t, (void)a; return 0; }
uint8_t gatt_client_get_mtu(hci_con_handle_t h, uint16_t *mtu) { (void)h; *mtu = 23; return 0; }
void    gatt_client_deserialize_characteristic(const uint8_t *p, int o, gatt_client_characteristic_t *c) { (void)p, (void)o, (void)c; }
void    gatt_client_deserialize_service(const uint8_t *p, int o, gatt_client_service_t *s) { (void)p, (void)o, (void)s; }
uint8_t gatt_client_discover_characteristics_for_handle_range_by_uuid16(btstack_packet_handler_t h, hci_con_handle_t c, uint16_t s, uint16_t e, uint16_t u) { (void)h, (void)c, (void)s, (void)e, (void)u; return 0; }
uint8_t gatt_client_discover_characteristics_for_service(btstack_packet_handler_t h, hci_con_handle_t c, gatt_client_service_t *s) { (void)h, (void)c, (void)s; return 0; }
uint8_t gatt_client_discover_primary_services_by_uuid128(btstack_packet_handler_t h, hci_con_handle_t c, const uint8_t *u) { (void)h, (void)c, (void)u; return 0; }
void    gatt_client_listen_for_characteristic_value_updates(gatt_client_notification_t *n, btstack_packet_handler_t h, hci_con_handle_t c, gatt_client_characteristic_t *x) { (void)n, (void)h, (void)c, (void)x; }
void    gatt_client_stop_listening_for_characteristic_value_updates(gatt_client_notification_t *n) { (void)n; }
uint8_t gatt_client_read_long_value_of_characteristic_using_value_handle(btstack_packet_handler_t h, hci_con_handle_t c, uint16_t v) { (void)h, (void)c, (void)v; return 0; }
uint8_t gatt_client_write_characteristic_descriptor_using_descriptor_handle(btstack_packet_handler_t h, hci_con_handle_t c, uint16_t d, uint16_t n, uint8_t *v) { (void)h, (void)c, (void)d, (void)n, (void)v; return 0; }
uint8_t gatt_client_write_value_of_characteristic_without_response(hci_con_handle_t c, uint16_t v, uint16_t n, uint8_t *d) { (void)c, (void)v, (void)n, (void)d; return 0; }
// clang-format on
