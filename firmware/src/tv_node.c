// A node as a TV box's remote. See tv_node.h.
//
// As in switch2_wake.c, the advertising commands are sent directly: through BTstack's own calls the
// random address would become the one the node scans and connects with too. BTstack does the rest:
// the link, its security, the attributes.

// =============================================================================
// Includes
// =============================================================================

#include "tv_node.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "btstack.h"
#include "hid_le.h"
#include "le.h"
#include "storage.h"
#include "tunnel_msg.h"
#include "tunnel_node.h"
#include "tv_report.h"

// =============================================================================
// Constants
// =============================================================================

// "Roam TV Box": flash TLV tag of tv_store_t.
#define TV_STORE_TAG (((uint32_t)'R' << 24) | ((uint32_t)'T' << 16) | ((uint32_t)'V' << 8) | 'B')

enum {
    TV_TICK_MS      = 50,
    TV_COMMAND_MS   = 1000, // for a command's answer
    TV_RETRY_MS     = 1000, // after the radio refused
    TV_LET_GO_MS    = 1000, // without TV_INPUT while something is held
    TV_STALE_MS     = 3000, // what was pressed this long ago isn't meant any more
    TV_UNKNOWN_MS   = 8000, // for a link to be encrypted while nothing may pair
    TV_SUBSCRIBE_MS = 2000, // for a known box to ask for reports; it may think it has

    TV_ADV_LEN      = 31,
    TV_ADV_INTERVAL = 0xA0, // 100 ms, in 0.625 ms units
    TV_ADV_IND      = 0x00,
    TV_ADV_CHANNELS = 0x07,
    TV_APPEARANCE   = 0x03C1, // keyboard: what boxes list as an accessory
    TV_FLAGS_PAIR   = 0x06,   // general discoverable, no BR/EDR
    TV_FLAGS_AWAY   = 0x04,

    // Asked of the box: 15 to 22.5 ms, and it needn't hear from a node with nothing to say 20 times
    // in a row.
    TV_INTERVAL_MIN = 12,
    TV_INTERVAL_MAX = 18,
    TV_LATENCY      = 20,
    TV_TIMEOUT      = 600, // 6 s

    TV_STORE_VERSION = 1,
};

typedef enum {
    TV_ADV_OFF = 0,
    TV_ADV_ADDRESS,
    TV_ADV_PARAMETERS,
    TV_ADV_DATA,
    TV_ADV_NAME,
    TV_ADV_ENABLE,
    TV_ADV_ON,
    TV_ADV_DISABLE,
} tv_adv_t;

// Kept in flash: only bytes, so there is no padding.
typedef struct {
    uint8_t version;
    uint8_t bonded;
    uint8_t box_type; // its identity address
    uint8_t box[BD_ADDR_LEN];
    uint8_t address[BD_ADDR_LEN]; // ours to it; zeros: none yet
    uint8_t name_length;
    uint8_t name[TUNNEL_TV_MAX_NAME];
} tv_store_t;

// =============================================================================
// State
// =============================================================================

static tv_store_t tv_store;
static tv_queue_t tv_queue;
static bool       tv_radio;
static bool       tv_aside;

static struct {
    tv_adv_t step;
    bool     asked;   // the step's command is on its way
    bool     pairing; // what the data says
    uint32_t since;
    bool     waits; // after a refusal
    uint32_t refused_at;
} tv_adv;

static struct {
    hci_con_handle_t handle;
    uint32_t         since;
    bool             encrypted;
    bool             subscribed;
    bool             ready;
    bool             sending;     // a place for a report is asked for
    bool             pairing_now; // BTstack tells the box our address
} tv_link = {.handle = HCI_CON_HANDLE_INVALID};

static bool     tv_pairing;
static uint32_t tv_pairing_until;
static uint32_t tv_input_at;
static bool     tv_making_address;
static uint8_t  tv_leds;
static uint8_t  tv_told[2] = {0xFF, 0xFF};

static uint16_t tv_handle_name;
static uint16_t tv_handle_map;
static uint16_t tv_handle_protocol;
static uint16_t tv_handle_control;
static uint16_t tv_handle_leds;
static uint16_t tv_handle_reports[TV_REPORT_COUNT];
static uint16_t tv_subscriptions[TV_REPORT_COUNT];

static btstack_timer_source_t                  tv_timer;
static btstack_packet_callback_registration_t  tv_hci_events;
static btstack_packet_callback_registration_t  tv_sm_events;
static btstack_context_callback_registration_t tv_can_send;
static btstack_crypto_random_t                 tv_random;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t tv_now(void)
{
    return btstack_run_loop_get_time_ms();
}

static bool tv_linked(void)
{
    return tv_link.handle != HCI_CON_HANDLE_INVALID;
}

static bool tv_has_address(void)
{
    return tv_store.address[0] != 0;
}

static void tv_save(void)
{
    tv_store.version = TV_STORE_VERSION;
    if (!storage_set(TV_STORE_TAG, &tv_store, sizeof tv_store)) {
        printf("[tv] can't store the box\n");
    }
}

static uint8_t tv_state(void)
{
    if (tv_link.ready) {
        return TUNNEL_TV_STATE_READY;
    }
    if (tv_pairing) {
        return TUNNEL_TV_STATE_PAIRING;
    }
    if (!tv_store.bonded) {
        return TUNNEL_TV_STATE_NONE;
    }
    return tv_linked() && tv_link.encrypted ? TUNNEL_TV_STATE_CONNECTED : TUNNEL_TV_STATE_AWAY;
}

static void tv_tell(void)
{
    uint8_t now[2] = {tv_state(), tv_leds};
    if (memcmp(now, tv_told, sizeof now) != 0) {
        memcpy(tv_told, now, sizeof now);
        tunnel_node_send_message(TUNNEL_TYPE_TV_STATUS, now, sizeof now);
    }
}

static void tv_forget(void)
{
    if (tv_store.bonded) {
        uint8_t type = tv_store.box_type;
        uint8_t box[BD_ADDR_LEN];
        memcpy(box, tv_store.box, sizeof box);
        tv_store.bonded = 0; // first, or bonds.c wouldn't see it
        bonds_le_changed();
        (void)bonds_le_forget(type, box);
    }
    memset(&tv_store, 0, sizeof tv_store);
    tv_save();
    tv_queue_reset(&tv_queue);
    if (tv_linked()) {
        tv_link.ready     = false;
        tv_link.encrypted = false;
        gap_disconnect(tv_link.handle);
    }
}

static void tv_pairing_over(void)
{
    tv_pairing = false;
    sm_set_io_capabilities(IO_CAPABILITY_KEYBOARD_DISPLAY); // as controllers have it
}

// While it pairs, the address BTstack names as ours is the one the box sees.
static void tv_name_own_address(bool ours)
{
    if (tv_link.pairing_now != ours) {
        tv_link.pairing_now = ours;
        hci_le_set_own_address_type(ours ? BD_ADDR_TYPE_LE_RANDOM : BD_ADDR_TYPE_LE_PUBLIC);
    }
}

// =============================================================================
// Reports
// =============================================================================

static void tv_send_next(void);

static void tv_on_can_send(void *context)
{
    (void)context;
    tv_link.sending = false;
    tv_report_t report;
    if (tv_link.ready && tv_queue_take(&tv_queue, &report)) {
        (void)att_server_notify(tv_link.handle, tv_handle_reports[report.id - 1], report.data,
                                report.length);
    }
    tv_send_next();
}

static void tv_send_next(void)
{
    if (!tv_link.ready || tv_link.sending || tv_queue.count == 0) {
        return;
    }
    tv_link.sending      = true;
    tv_can_send.callback = &tv_on_can_send;
    if (att_server_register_can_send_now_callback(&tv_can_send, tv_link.handle) !=
        ERROR_CODE_SUCCESS) {
        tv_link.sending = false; // the next tick asks again
    }
}

static void tv_check_ready(void)
{
    if (!tv_linked() || tv_link.ready || !tv_link.encrypted || !tv_store.bonded ||
        (!tv_link.subscribed && tv_now() - tv_link.since < TV_SUBSCRIBE_MS)) {
        return;
    }
    tv_link.ready = true;
    if (tv_now() - tv_input_at > TV_STALE_MS) {
        tv_queue_reset(&tv_queue);
    }
    gap_request_connection_parameter_update(tv_link.handle, TV_INTERVAL_MIN, TV_INTERVAL_MAX,
                                            TV_LATENCY, TV_TIMEOUT);
    printf("[tv] ready\n");
    tv_send_next();
}

// =============================================================================
// Attributes
// =============================================================================

static uint16_t tv_on_read(hci_con_handle_t handle, uint16_t attribute, uint16_t offset,
                           uint8_t *buffer, uint16_t size)
{
    (void)handle;
    if (attribute == tv_handle_name) {
        return att_read_callback_handle_blob(tv_store.name, tv_store.name_length, offset, buffer,
                                             size);
    }
    if (attribute == tv_handle_map) {
        return att_read_callback_handle_blob(TV_REPORT_MAP, (uint16_t)TV_REPORT_MAP_LENGTH, offset,
                                             buffer, size);
    }
    if (attribute == tv_handle_protocol) {
        return att_read_callback_handle_byte(1, offset, buffer, size); // report protocol
    }
    if (attribute == tv_handle_leds) {
        return att_read_callback_handle_byte(tv_leds, offset, buffer, size);
    }
    for (int i = 0; i < TV_REPORT_COUNT; i++) {
        if (attribute == tv_handle_reports[i]) {
            const tv_report_t *last = &tv_queue.last[i];
            return att_read_callback_handle_blob(last->data, last->length, offset, buffer, size);
        }
        if (attribute == tv_handle_reports[i] + 1) {
            return att_read_callback_handle_little_endian_16(tv_subscriptions[i], offset, buffer,
                                                             size);
        }
    }
    return 0;
}

static int tv_on_write(hci_con_handle_t handle, uint16_t attribute, uint16_t mode, uint16_t offset,
                       uint8_t *buffer, uint16_t size)
{
    (void)offset;
    if (mode != ATT_TRANSACTION_MODE_NONE || handle != tv_link.handle) {
        return 0;
    }
    if (attribute == tv_handle_leds && size >= 1) {
        tv_leds = buffer[0] & 0x1F;
        tv_tell();
    }
    for (int i = 0; i < TV_REPORT_COUNT; i++) {
        if (attribute == tv_handle_reports[i] + 1 && size >= 2) {
            tv_subscriptions[i] = le_rd16(buffer);
            tv_link.subscribed  = tv_subscriptions[TV_REPORT_KEYBOARD - 1] != 0;
            tv_check_ready();
            tv_tell();
        }
    }
    return 0;
}

static uint16_t tv_add(uint16_t uuid, uint16_t properties, uint8_t security, const uint8_t *data,
                       uint16_t length)
{
    return att_db_util_add_characteristic_uuid16(uuid, properties, security, security,
                                                 (uint8_t *)data, length);
}

static uint16_t tv_add_report(uint8_t id, uint8_t type, uint16_t properties)
{
    uint8_t  reference[2] = {id, type};
    uint16_t handle = tv_add(ORG_BLUETOOTH_CHARACTERISTIC_REPORT, properties | ATT_PROPERTY_DYNAMIC,
                             ATT_SECURITY_ENCRYPTED, NULL, 0);
    att_db_util_add_descriptor_uuid16(ORG_BLUETOOTH_DESCRIPTOR_REPORT_REFERENCE, ATT_PROPERTY_READ,
                                      ATT_SECURITY_NONE, ATT_SECURITY_NONE, reference,
                                      sizeof reference);
    return handle;
}

// Boxes remember what is where: once released, things are only added at the end.
static void tv_add_attributes(void)
{
    static const uint8_t APPEARANCE[2] = {TV_APPEARANCE & 0xFF, TV_APPEARANCE >> 8};
    static const uint8_t BATTERY       = 100;
    // pid.codes, a test ID, as the node's controllers on USB have.
    static const uint8_t PNP[7] = {
        DEVICE_ID_VENDOR_ID_SOURCE_USB, 0x09, 0x12, 0x04, 0x00, 0x00, 0x01};
    // HID 1.11, no country; it can wake the box, and connects by itself.
    static const uint8_t HID_INFORMATION[4] = {0x11, 0x01, 0x00, 0x03};

    att_db_util_init();
    att_db_util_add_service_uuid16(ORG_BLUETOOTH_SERVICE_GENERIC_ACCESS);
    tv_handle_name = tv_add(ORG_BLUETOOTH_CHARACTERISTIC_GAP_DEVICE_NAME,
                            ATT_PROPERTY_READ | ATT_PROPERTY_DYNAMIC, ATT_SECURITY_NONE, NULL, 0);
    tv_add(ORG_BLUETOOTH_CHARACTERISTIC_GAP_APPEARANCE, ATT_PROPERTY_READ, ATT_SECURITY_NONE,
           APPEARANCE, sizeof APPEARANCE);

    att_db_util_add_service_uuid16(ORG_BLUETOOTH_SERVICE_DEVICE_INFORMATION);
    tv_add(ORG_BLUETOOTH_CHARACTERISTIC_PNP_ID, ATT_PROPERTY_READ, ATT_SECURITY_NONE, PNP,
           sizeof PNP);

    att_db_util_add_service_uuid16(ORG_BLUETOOTH_SERVICE_BATTERY_SERVICE);
    tv_add(ORG_BLUETOOTH_CHARACTERISTIC_BATTERY_LEVEL, ATT_PROPERTY_READ, ATT_SECURITY_NONE,
           &BATTERY, 1);

    att_db_util_add_service_uuid16(ORG_BLUETOOTH_SERVICE_HUMAN_INTERFACE_DEVICE);
    tv_handle_protocol =
        tv_add(ORG_BLUETOOTH_CHARACTERISTIC_PROTOCOL_MODE,
               ATT_PROPERTY_READ | ATT_PROPERTY_WRITE_WITHOUT_RESPONSE | ATT_PROPERTY_DYNAMIC,
               ATT_SECURITY_NONE, NULL, 0);
    for (uint8_t id = 1; id <= TV_REPORT_COUNT; id++) {
        tv_handle_reports[id - 1] =
            tv_add_report(id, HID_REPORT_TYPE_INPUT, ATT_PROPERTY_READ | ATT_PROPERTY_NOTIFY);
    }
    tv_handle_leds =
        tv_add_report(TV_REPORT_KEYBOARD, HID_REPORT_TYPE_OUTPUT,
                      ATT_PROPERTY_READ | ATT_PROPERTY_WRITE | ATT_PROPERTY_WRITE_WITHOUT_RESPONSE);
    tv_handle_map =
        tv_add(ORG_BLUETOOTH_CHARACTERISTIC_REPORT_MAP, ATT_PROPERTY_READ | ATT_PROPERTY_DYNAMIC,
               ATT_SECURITY_ENCRYPTED, NULL, 0);
    tv_add(ORG_BLUETOOTH_CHARACTERISTIC_HID_INFORMATION, ATT_PROPERTY_READ, ATT_SECURITY_NONE,
           HID_INFORMATION, sizeof HID_INFORMATION);
    tv_handle_control = tv_add(ORG_BLUETOOTH_CHARACTERISTIC_HID_CONTROL_POINT,
                               ATT_PROPERTY_WRITE_WITHOUT_RESPONSE | ATT_PROPERTY_DYNAMIC,
                               ATT_SECURITY_NONE, NULL, 0);
    (void)tv_handle_control; // suspend: nothing to do
    att_server_init(att_db_util_get_address(), &tv_on_read, &tv_on_write);
}

// =============================================================================
// Advertising
// =============================================================================

static void tv_adv_go(tv_adv_t step)
{
    tv_adv.step  = step;
    tv_adv.asked = false;
    tv_adv.since = tv_now();
}

static void tv_adv_failed(const char *why)
{
    printf("[tv] can't advertise now (step %d, %s)\n", (int)tv_adv.step, why);
    // Off for certain, whatever became of it; then from the start.
    bool was_disabling = tv_adv.step == TV_ADV_DISABLE;
    tv_adv_go(was_disabling ? TV_ADV_OFF : TV_ADV_DISABLE);
    tv_adv.waits      = true;
    tv_adv.refused_at = tv_now();
}

static uint8_t tv_adv_data(uint8_t out[TV_ADV_LEN])
{
    const uint8_t data[] = {2,
                            BLUETOOTH_DATA_TYPE_FLAGS,
                            tv_adv.pairing ? TV_FLAGS_PAIR : TV_FLAGS_AWAY,
                            3,
                            BLUETOOTH_DATA_TYPE_APPEARANCE,
                            TV_APPEARANCE & 0xFF,
                            TV_APPEARANCE >> 8,
                            3,
                            BLUETOOTH_DATA_TYPE_COMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS,
                            ORG_BLUETOOTH_SERVICE_HUMAN_INTERFACE_DEVICE & 0xFF,
                            ORG_BLUETOOTH_SERVICE_HUMAN_INTERFACE_DEVICE >> 8};
    memset(out, 0, TV_ADV_LEN);
    memcpy(out, data, sizeof data);
    return sizeof data;
}

static uint8_t tv_adv_name(uint8_t out[TV_ADV_LEN])
{
    memset(out, 0, TV_ADV_LEN);
    out[0] = (uint8_t)(tv_store.name_length + 1);
    out[1] = BLUETOOTH_DATA_TYPE_COMPLETE_LOCAL_NAME;
    memcpy(&out[2], tv_store.name, tv_store.name_length);
    return (uint8_t)(tv_store.name_length + 2);
}

static void tv_adv_send_step(void)
{
    uint8_t   data[TV_ADV_LEN];
    uint8_t   length;
    bd_addr_t none = {0};
    switch (tv_adv.step) {
    case TV_ADV_ADDRESS:
        hci_le_random_address_set(tv_store.address); // BTstack stops its scan for it
        break;
    case TV_ADV_PARAMETERS:
        hci_send_cmd(&hci_le_set_advertising_parameters, TV_ADV_INTERVAL, TV_ADV_INTERVAL,
                     TV_ADV_IND, BD_ADDR_TYPE_LE_RANDOM, 0, none, TV_ADV_CHANNELS, 0);
        break;
    case TV_ADV_DATA:
        length = tv_adv_data(data);
        hci_send_cmd(&hci_le_set_advertising_data, length, data);
        break;
    case TV_ADV_NAME:
        length = tv_adv_name(data);
        hci_send_cmd(&hci_le_set_scan_response_data, length, data);
        break;
    case TV_ADV_ENABLE:
    case TV_ADV_DISABLE:
        hci_send_cmd(&hci_le_set_advertise_enable, tv_adv.step == TV_ADV_ENABLE);
        break;
    default:
        break;
    }
}

static uint16_t tv_adv_opcode(void)
{
    switch (tv_adv.step) {
    case TV_ADV_ADDRESS:
        return HCI_OPCODE_HCI_LE_SET_RANDOM_ADDRESS;
    case TV_ADV_PARAMETERS:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISING_PARAMETERS;
    case TV_ADV_DATA:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISING_DATA;
    case TV_ADV_NAME:
        return HCI_OPCODE_HCI_LE_SET_SCAN_RESPONSE_DATA;
    case TV_ADV_ENABLE:
    case TV_ADV_DISABLE:
        return HCI_OPCODE_HCI_LE_SET_ADVERTISE_ENABLE;
    default:
        return 0;
    }
}

static void tv_adv_answered(uint8_t status)
{
    if (tv_adv.step == TV_ADV_DISABLE) {
        tv_adv_go(TV_ADV_OFF); // it was off already, if that's what it says
    } else if (status != ERROR_CODE_SUCCESS) {
        tv_adv_failed("refused");
    } else {
        tv_adv_go(tv_adv.step + 1);
    }
}

static void tv_adv_tick(void)
{
    uint32_t now = tv_now();
    bool wanted  = tv_has_address() && !tv_linked() && !tv_aside && (tv_pairing || tv_store.bonded);
    if (tv_adv.step == TV_ADV_OFF) {
        if (!wanted || (tv_adv.waits && now - tv_adv.refused_at < TV_RETRY_MS)) {
            return;
        }
        tv_adv.waits   = false;
        tv_adv.pairing = tv_pairing;
        tv_adv_go(TV_ADV_ADDRESS);
    } else if (tv_adv.step == TV_ADV_ON) {
        if (wanted && tv_adv.pairing == tv_pairing) {
            return;
        }
        tv_adv_go(TV_ADV_DISABLE);
    }
    if (tv_adv.asked) {
        if (now - tv_adv.since > TV_COMMAND_MS) {
            tv_adv_failed("no answer");
        }
        return;
    }
    if (tv_adv.step == TV_ADV_ADDRESS && hid_le_busy()) {
        tv_adv.since = now; // setting the address would end that attempt
        return;
    }
    if (hci_can_send_command_packet_now()) {
        tv_adv.asked = true; // the answer can come from inside the call
        tv_adv_send_step();
    }
}

// =============================================================================
// Events
// =============================================================================

static void tv_on_random(void *context)
{
    (void)context;
    tv_making_address   = false;
    tv_store.address[0] = (uint8_t)(tv_store.address[0] | 0xC0); // static
    tv_save();
}

static void tv_on_tick(btstack_timer_source_t *timer)
{
    uint32_t now = tv_now();
    // Not while a box is at it: that ends by itself.
    if (tv_pairing && !tv_link.pairing_now && (int32_t)(now - tv_pairing_until) >= 0) {
        tv_pairing_over();
    }
    if (tv_radio && tv_pairing && !tv_has_address() && !tv_making_address) {
        tv_making_address = true;
        btstack_crypto_random_generate(&tv_random, tv_store.address, BD_ADDR_LEN, &tv_on_random,
                                       NULL);
    }
    if (tv_queue_held(&tv_queue) && now - tv_input_at > TV_LET_GO_MS) {
        tv_queue_release(&tv_queue);
    }
    if (tv_linked() && !tv_link.encrypted && !tv_pairing && now - tv_link.since > TV_UNKNOWN_MS) {
        gap_disconnect(tv_link.handle);
        tv_link.since = now;
    }
    if (tv_radio && !tv_making_address) {
        tv_adv_tick();
    }
    tv_check_ready();
    tv_send_next();
    tv_tell();
    btstack_run_loop_set_timer(timer, TV_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

static void tv_link_gone(void)
{
    tv_name_own_address(false);
    sm_set_io_capabilities(IO_CAPABILITY_KEYBOARD_DISPLAY); // as controllers have it
    memset(&tv_link, 0, sizeof tv_link);
    tv_link.handle = HCI_CON_HANDLE_INVALID;
    memset(tv_subscriptions, 0, sizeof tv_subscriptions);
    tv_leds = 0;
    tv_queue_reset(&tv_queue);
}

static void tv_on_connected(const uint8_t *packet)
{
    if (gap_subevent_le_connection_complete_get_status(packet) != ERROR_CODE_SUCCESS ||
        gap_subevent_le_connection_complete_get_role(packet) != HCI_ROLE_SLAVE) {
        return;
    }
    tv_adv_go(TV_ADV_OFF); // the radio stops by itself
    hci_con_handle_t  handle = gap_subevent_le_connection_complete_get_connection_handle(packet);
    hci_connection_t *link   = hci_connection_for_handle(handle);
    if (link == NULL) {
        return;
    }
    // The address it was called at goes into the keys; BTstack took the other one.
    link->sm_connection.sm_own_addr_type = BD_ADDR_TYPE_LE_RANDOM;
    memcpy(link->sm_connection.sm_own_address, tv_store.address, BD_ADDR_LEN);
    memset(&tv_link, 0, sizeof tv_link);
    tv_link.handle = handle;
    tv_link.since  = tv_now();
    if (tv_pairing) {
        // No number to compare: it would have to be confirmed in the window too.
        sm_set_io_capabilities(IO_CAPABILITY_NO_INPUT_NO_OUTPUT);
    }
    printf("[tv] a box has connected\n");
}

static void tv_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case BTSTACK_EVENT_STATE:
        tv_radio = btstack_event_state_get_state(packet) == HCI_STATE_WORKING;
        if (!tv_radio) {
            tv_adv_go(TV_ADV_OFF);
            tv_link_gone();
        }
        break;
    case HCI_EVENT_COMMAND_COMPLETE:
        if (size >= 6 && tv_adv.asked && little_endian_read_16(packet, 3) == tv_adv_opcode()) {
            tv_adv_answered(packet[5]);
        }
        break;
    case HCI_EVENT_META_GAP:
        if (hci_event_gap_meta_get_subevent_code(packet) == GAP_SUBEVENT_LE_CONNECTION_COMPLETE) {
            tv_on_connected(packet);
        }
        break;
    case HCI_EVENT_DISCONNECTION_COMPLETE:
        if (tv_linked() &&
            hci_event_disconnection_complete_get_connection_handle(packet) == tv_link.handle) {
            printf("[tv] the box has gone (reason 0x%02x)\n",
                   hci_event_disconnection_complete_get_reason(packet));
            tv_link_gone();
        }
        break;
    default:
        break;
    }
}

static void tv_on_bonded(const uint8_t *packet)
{
    bd_addr_t box;
    sm_event_identity_created_get_identity_address(packet, box);
    tv_store.box_type = (uint8_t)(sm_event_identity_created_get_identity_addr_type(packet) & 1);
    memcpy(tv_store.box, box, sizeof box);
    tv_store.bonded = 1;
    tv_save();
    bonds_le_changed();
}

static void tv_on_sm_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    // Every one of them starts with its link's handle.
    if (packet_type != HCI_EVENT_PACKET || size < 4 || !tv_linked() ||
        little_endian_read_16(packet, 2) != tv_link.handle) {
        return;
    }
    switch (hci_event_packet_get_type(packet)) {
    case SM_EVENT_PAIRING_STARTED:
        tv_name_own_address(true);
        break;
    case SM_EVENT_JUST_WORKS_REQUEST:
        if (tv_pairing) {
            sm_just_works_confirm(tv_link.handle);
        } else {
            sm_bonding_decline(tv_link.handle);
        }
        break;
    case SM_EVENT_NUMERIC_COMPARISON_REQUEST:
    case SM_EVENT_PASSKEY_INPUT_NUMBER:
        sm_bonding_decline(tv_link.handle); // not asked for what it says it can't
        break;
    case SM_EVENT_IDENTITY_CREATED:
        if (tv_pairing) {
            tv_on_bonded(packet);
        }
        break;
    case SM_EVENT_PAIRING_COMPLETE:
        tv_name_own_address(false);
        if (sm_event_pairing_complete_get_status(packet) == ERROR_CODE_SUCCESS && tv_store.bonded) {
            printf("[tv] paired\n");
            tv_pairing_over();
            tv_link.encrypted = true;
            tv_link.since     = tv_now();
        } else {
            printf("[tv] pairing failed (status 0x%02x, reason 0x%02x)\n",
                   sm_event_pairing_complete_get_status(packet),
                   sm_event_pairing_complete_get_reason(packet));
            gap_disconnect(tv_link.handle);
        }
        break;
    case SM_EVENT_REENCRYPTION_COMPLETE:
        if (sm_event_reencryption_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            tv_link.encrypted = true;
            tv_link.since     = tv_now();
            tv_check_ready();
        }
        break;
    case SM_EVENT_IDENTITY_RESOLVING_FAILED:
        if (!tv_pairing) {
            gap_disconnect(tv_link.handle); // a stranger
        }
        break;
    default:
        break;
    }
    tv_tell();
}

// =============================================================================
// Public API
// =============================================================================

void tv_node_init(void)
{
    tv_queue_reset(&tv_queue);
    tv_add_attributes();
    tv_hci_events.callback = &tv_on_hci_event;
    hci_add_event_handler(&tv_hci_events);
    tv_sm_events.callback = &tv_on_sm_event;
    sm_add_event_handler(&tv_sm_events);

    if (storage_get(TV_STORE_TAG, &tv_store, sizeof tv_store) != sizeof tv_store ||
        tv_store.version != TV_STORE_VERSION || tv_store.name_length > TUNNEL_TV_MAX_NAME) {
        memset(&tv_store, 0, sizeof tv_store);
    }
    btstack_run_loop_set_timer_handler(&tv_timer, &tv_on_tick);
    btstack_run_loop_set_timer(&tv_timer, TV_TICK_MS);
    btstack_run_loop_add_timer(&tv_timer);
}

static uint8_t tv_on_set(const tunnel_frame_t *frame)
{
    if (frame->length < 1) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    switch (frame->payload[0]) {
    case TUNNEL_TV_PAIR: {
        uint16_t seconds = frame->length >= 4 ? le_rd16(&frame->payload[1]) : 0;
        size_t   name    = frame->length >= 4 ? frame->length - 3u : 0;
        if (seconds < TUNNEL_TV_MIN_SECONDS || seconds > TUNNEL_TV_MAX_SECONDS ||
            name > TUNNEL_TV_MAX_NAME) {
            return TUNNEL_ERROR_TOO_SHORT;
        }
        if (tv_making_address) {
            return 0; // it was told a moment ago, and is at it
        }
        // BTstack would drop the pairing used longest ago to keep the box's.
        if (le_device_db_count() - tv_node_boxes() >= le_device_db_max_count()) {
            printf("[tv] no room: every place for an LE pairing is taken\n");
            return TUNNEL_ERROR_REPORT_REFUSED;
        }
        tv_forget();
        tv_store.name_length = (uint8_t)name;
        memcpy(tv_store.name, &frame->payload[3], name);
        tv_pairing       = true;
        tv_pairing_until = tv_now() + seconds * 1000u;
        break;
    }
    case TUNNEL_TV_STOP:
        if (tv_pairing) {
            tv_pairing_over();
        }
        break;
    case TUNNEL_TV_FORGET:
        tv_pairing_over();
        tv_forget();
        break;
    default:
        return TUNNEL_ERROR_TOO_SHORT;
    }
    tv_tell();
    return 0;
}

uint8_t tv_node_on_frame(const tunnel_frame_t *frame)
{
    if (frame->type == TUNNEL_TYPE_TV_SET) {
        return tv_on_set(frame);
    }
    uint32_t now = tv_now();
    if (!tv_link.ready && now - tv_input_at > TV_STALE_MS) {
        tv_queue_reset(&tv_queue);
    }
    if (frame->length < 1 ||
        !tv_queue_put(&tv_queue, frame->payload[0], &frame->payload[1], frame->length - 1u)) {
        return TUNNEL_ERROR_TOO_SHORT;
    }
    tv_input_at = now;
    tv_send_next();
    return 0;
}

void tv_node_on_sync(void)
{
    tv_queue_release(&tv_queue);
    memset(tv_told, 0xFF, sizeof tv_told);
    tv_tell();
}

bool tv_node_has_link(uint16_t handle)
{
    return tv_linked() && handle == tv_link.handle;
}

bool tv_node_is_box(uint8_t address_type, const uint8_t address[6])
{
    return tv_store.bonded && (address_type & 1) == tv_store.box_type &&
           memcmp(address, tv_store.box, BD_ADDR_LEN) == 0;
}

int tv_node_boxes(void)
{
    return tv_store.bonded;
}

bool tv_node_busy(void)
{
    return tv_link.pairing_now;
}

bool tv_node_stand_aside(bool aside)
{
    tv_aside = aside;
    return tv_adv.step == TV_ADV_OFF;
}

void tv_node_bonds_cleared(void)
{
    tv_pairing_over();
    tv_forget();
}
