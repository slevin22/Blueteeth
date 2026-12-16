/*
 * Switch 2 controllers over BLE. See switch2.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "switch2.h"

#include <stdio.h>
#include <string.h>

#include "btstack_tlv.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    SWITCH2_MAX_LINKS = 9, // matches MAX_NR_HCI_CONNECTIONS
    SWITCH2_MAX_SEEN  = 8,

    // Advert manufacturer data (AD type 0xFF), offsets from the company ID.
    SWITCH2_COMPANY       = 0x0553, // Nintendo
    SWITCH2_VENDOR        = 0x057E,
    SWITCH2_AD_VENDOR_AT  = 5,
    SWITCH2_AD_PRODUCT_AT = 7,
    SWITCH2_AD_HOST_AT    = 0x0C, // bonded host address, reversed; zeros if none
    SWITCH2_AD_MIN_LEN    = SWITCH2_AD_HOST_AT + 6,

    // Product IDs from 0x2060 (research §9.1).
    SWITCH2_PRODUCT_FIRST = 0x2060,
    SWITCH2_PRODUCT_LAST  = 0x207F,

    // 7.5 ms, the least BLE allows (the console uses 5 ms through a vendor
    // command), in 1.25 ms units; supervision timeout 2 s in 10 ms units.
    SWITCH2_INTERVAL = 6,
    SWITCH2_TIMEOUT  = 200,

    SWITCH2_UUID_LEN = 16,
    // Report ID plus the longest notification at the largest ATT MTU.
    SWITCH2_REPORT_MAX = 1 + 251,
};

typedef enum {
    SWITCH2_IDLE = 0,
    SWITCH2_FINDING_SERVICE,
    SWITCH2_FINDING_CHARACTERISTICS,
    SWITCH2_ENABLING_INPUT,
    SWITCH2_ENABLING_RESPONSES,
    SWITCH2_READY,
} switch2_step_t;

// Nintendo's service and the characteristics used (research §13.2).
static const uint8_t SWITCH2_SERVICE[SWITCH2_UUID_LEN] = {
    0xab, 0x7d, 0xe9, 0xbe, 0x89, 0xfe, 0x49, 0xad, 0x82, 0x8f, 0x11, 0x8f, 0x09, 0xdf, 0x7f, 0xd0};
static const uint8_t SWITCH2_INPUT[SWITCH2_UUID_LEN] = {
    0xab, 0x7d, 0xe9, 0xbe, 0x89, 0xfe, 0x49, 0xad, 0x82, 0x8f, 0x11, 0x8f, 0x09, 0xdf, 0x7f, 0xd2};
static const uint8_t SWITCH2_COMMAND[SWITCH2_UUID_LEN] = {
    0x64, 0x9d, 0x4a, 0xc9, 0x8e, 0xb7, 0x4e, 0x6c, 0xaf, 0x44, 0x1e, 0xa5, 0x4f, 0xe5, 0xf0, 0x05};
static const uint8_t SWITCH2_RESPONSE[SWITCH2_UUID_LEN] = {
    0xc7, 0x65, 0xa9, 0x61, 0xd9, 0xd8, 0x4d, 0x36, 0xa2, 0x0a, 0x53, 0x15, 0xb1, 0x11, 0x83, 0x6a};
// Vibration output: one per model (Joy-Con 2 L, R, Pro 2, GameCube).
static const uint8_t SWITCH2_VIBRATION[][SWITCH2_UUID_LEN] = {
    {0x28, 0x93, 0x26, 0xcb, 0xa4, 0x71, 0x48, 0x5d, 0xa8, 0xf4, 0x24, 0x0c, 0x14, 0xf1, 0x82,
     0x41},
    {0xfa, 0x19, 0xb0, 0xfb, 0xcd, 0x1f, 0x46, 0xa7, 0x84, 0xa1, 0xbb, 0xb0, 0x9e, 0x00, 0xc1,
     0x49},
    {0xcc, 0x48, 0x3f, 0x51, 0x92, 0x58, 0x42, 0x7d, 0xa9, 0x39, 0x63, 0x0c, 0x31, 0xf7, 0x2b,
     0x05},
    {0x3f, 0x8f, 0xb6, 0x70, 0xab, 0x25, 0x45, 0xbf, 0xb5, 0x40, 0x38, 0xc7, 0x28, 0x34, 0xd0,
     0x64},
};

// Vendor-defined reports, IDs as in switch2.h; sizes as the controller
// sends them (63-byte state, 42-byte vibration).
static const uint8_t SWITCH2_DESCRIPTOR[] = {
    0x06, 0x00, 0xFF, // Usage Page (Vendor)
    0x09, 0x01,       // Usage (1)
    0xA1, 0x01,       // Collection (Application)
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x85,
    0x05, 0x09, 0x02, 0x95, 0x3F, 0x81, 0x02,       //   Input 0x05: state
    0x85, 0x06, 0x09, 0x03, 0x95, 0x3F, 0x81, 0x02, //   Input 0x06: command response
    0x85, 0x01, 0x09, 0x04, 0x95, 0x2A, 0x91, 0x02, //   Output 0x01: vibration
    0x85, 0x02, 0x09, 0x05, 0x95, 0x3F, 0x91, 0x02, //   Output 0x02: command
    0xC0,                                           // End Collection
};

// =============================================================================
// Types and state
// =============================================================================

typedef struct {
    bool      used;
    bool      claimed; // `pair` named it: connect whenever it advertises
    bd_addr_t address;
    uint16_t  product_id;
} switch2_seen_t;

typedef struct {
    bool                         used;
    hci_con_handle_t             handle;
    uint8_t                      address_type;
    bd_addr_t                    address;
    uint16_t                     product_id;
    switch2_step_t               step;
    gatt_client_service_t        service;
    bool                         found_service;
    gatt_client_characteristic_t input;
    gatt_client_characteristic_t response;
    gatt_client_characteristic_t command;
    gatt_client_characteristic_t vibration;
    bool                         found_input, found_response, found_command, found_vibration;
    gatt_client_notification_t   input_listener;
    gatt_client_notification_t   response_listener;
} switch2_link_t;

static switch2_seen_t switch2_seen[SWITCH2_MAX_SEEN];

// Controllers paired here with `pair`, kept in flash: a Switch 2 controller
// connects without Bluetooth bonding, so nothing else remembers it across a
// restart ("Roamba Switch 2 Known").
#define SWITCH2_KNOWN_TAG (((uint32_t)'R' << 24) | ((uint32_t)'S' << 16) | ((uint32_t)'2' << 8) | 'K')
static bd_addr_t switch2_known[SWITCH2_MAX_SEEN];
static int       switch2_known_count = -1; // -1: not loaded yet

static const btstack_tlv_t *switch2_tlv(void **context)
{
    const btstack_tlv_t *tlv = NULL;
    btstack_tlv_get_instance(&tlv, context);
    return tlv;
}

static void switch2_known_load(void)
{
    if (switch2_known_count >= 0) {
        return;
    }
    void                *context = NULL;
    const btstack_tlv_t *tlv     = switch2_tlv(&context);
    int size = tlv == NULL ? 0 : tlv->get_tag(context, SWITCH2_KNOWN_TAG, (uint8_t *)switch2_known,
                                              sizeof switch2_known);
    switch2_known_count = size > 0 ? size / BD_ADDR_LEN : 0;
}

static bool switch2_is_known(const bd_addr_t address)
{
    switch2_known_load();
    for (int i = 0; i < switch2_known_count; i++) {
        if (memcmp(switch2_known[i], address, BD_ADDR_LEN) == 0) {
            return true;
        }
    }
    return false;
}

static void switch2_remember(const bd_addr_t address)
{
    if (switch2_is_known(address)) {
        return;
    }
    if (switch2_known_count == SWITCH2_MAX_SEEN) {
        // Full: drop the oldest.
        memmove(switch2_known[0], switch2_known[1], (SWITCH2_MAX_SEEN - 1) * BD_ADDR_LEN);
        switch2_known_count--;
    }
    memcpy(switch2_known[switch2_known_count++], address, BD_ADDR_LEN);
    void                *context = NULL;
    const btstack_tlv_t *tlv     = switch2_tlv(&context);
    if (tlv != NULL) {
        tlv->store_tag(context, SWITCH2_KNOWN_TAG, (const uint8_t *)switch2_known,
                       (uint32_t)(switch2_known_count * BD_ADDR_LEN));
    }
}
static int            switch2_seen_next; // oldest entry, replaced when full
static switch2_link_t switch2_links[SWITCH2_MAX_LINKS];
static uint8_t        switch2_report[SWITCH2_REPORT_MAX];

// =============================================================================
// Helpers
// =============================================================================

static switch2_seen_t *switch2_seen_find(const bd_addr_t address)
{
    for (int i = 0; i < SWITCH2_MAX_SEEN; i++) {
        if (switch2_seen[i].used && memcmp(switch2_seen[i].address, address, BD_ADDR_LEN) == 0) {
            return &switch2_seen[i];
        }
    }
    return NULL;
}

static switch2_seen_t *switch2_seen_add(const bd_addr_t address, uint16_t product_id)
{
    switch2_seen_t *seen = switch2_seen_find(address);
    if (seen == NULL) {
        // Prefer a free or unclaimed slot; claimed ones go last.
        for (int tries = 0; tries < SWITCH2_MAX_SEEN; tries++) {
            seen              = &switch2_seen[switch2_seen_next];
            switch2_seen_next = (switch2_seen_next + 1) % SWITCH2_MAX_SEEN;
            if (!seen->used || !seen->claimed) {
                break;
            }
        }
        memset(seen, 0, sizeof *seen);
        seen->used = true;
        memcpy(seen->address, address, BD_ADDR_LEN);
    }
    seen->product_id = product_id;
    return seen;
}

static switch2_link_t *switch2_link_by_handle(hci_con_handle_t handle)
{
    for (int i = 0; i < SWITCH2_MAX_LINKS; i++) {
        if (switch2_links[i].used && switch2_links[i].handle == handle) {
            return &switch2_links[i];
        }
    }
    return NULL;
}

static const char *switch2_name(uint16_t product_id)
{
    switch (product_id) {
    case 0x2066:
        return "Joy-Con 2 (R)";
    case 0x2067:
        return "Joy-Con 2 (L)";
    case 0x2069:
        return "Switch 2 Pro Controller";
    case 0x2073:
        return "Nintendo GameCube Controller";
    default:
        return "Switch 2 controller";
    }
}

static void switch2_fail(switch2_link_t *link, const char *what, uint8_t status)
{
    printf("[switch2] %s: %s (status 0x%02x); disconnecting\n", bd_addr_to_str(link->address), what,
           status);
    link->step = SWITCH2_IDLE;
    gap_disconnect(link->handle);
}

static void switch2_on_gatt_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                  uint16_t size);

static void switch2_announce(switch2_link_t *link)
{
    tunnel_node_ids_t ids = {
        .source     = TUNNEL_ID_SOURCE_USB,
        .vendor_id  = SWITCH2_VENDOR,
        .product_id = link->product_id,
        .version    = 0,
    };
    printf("[switch2] %s: %s ready\n", bd_addr_to_str(link->address),
           switch2_name(link->product_id));
    tunnel_node_device_up(TUNNEL_TRANSPORT_LE, (uint16_t)(SWITCH2_ID_FLAG | link->handle),
                          link->address_type, link->address, &ids, switch2_name(link->product_id),
                          SWITCH2_DESCRIPTOR, sizeof SWITCH2_DESCRIPTOR);
}

static void switch2_on_characteristic(switch2_link_t *link, const gatt_client_characteristic_t *c)
{
    if (memcmp(c->uuid128, SWITCH2_INPUT, SWITCH2_UUID_LEN) == 0) {
        link->input       = *c;
        link->found_input = true;
    } else if (memcmp(c->uuid128, SWITCH2_RESPONSE, SWITCH2_UUID_LEN) == 0) {
        link->response       = *c;
        link->found_response = true;
    } else if (memcmp(c->uuid128, SWITCH2_COMMAND, SWITCH2_UUID_LEN) == 0) {
        link->command       = *c;
        link->found_command = true;
    } else {
        for (size_t i = 0; i < sizeof SWITCH2_VIBRATION / sizeof SWITCH2_VIBRATION[0]; i++) {
            if (memcmp(c->uuid128, SWITCH2_VIBRATION[i], SWITCH2_UUID_LEN) == 0) {
                link->vibration       = *c;
                link->found_vibration = true;
            }
        }
    }
}

// Turns on notifications for `c` by writing its CCCD, which sits right
// after the value (research §13.2). Written by handle: the controller never
// answers the descriptor discovery that BTstack's
// gatt_client_write_client_characteristic_configuration does first, so that
// call waits for the 30 s ATT timeout and fails.
static uint8_t switch2_enable_notifications(switch2_link_t                     *link,
                                            const gatt_client_characteristic_t *c)
{
    static const uint8_t notify[2] = {0x01, 0x00};
    return gatt_client_write_characteristic_descriptor_using_descriptor_handle(
        &switch2_on_gatt_event, link->handle, (uint16_t)(c->value_handle + 1), sizeof notify,
        (uint8_t *)notify);
}

// The step after `link->step` finished.
static void switch2_next(switch2_link_t *link)
{
    uint8_t status = ERROR_CODE_SUCCESS;
    switch (link->step) {
    case SWITCH2_FINDING_SERVICE:
        if (!link->found_service) {
            switch2_fail(link, "no Switch 2 service", 0);
            return;
        }
        link->step = SWITCH2_FINDING_CHARACTERISTICS;
        status     = gatt_client_discover_characteristics_for_service(&switch2_on_gatt_event,
                                                                      link->handle, &link->service);
        break;
    case SWITCH2_FINDING_CHARACTERISTICS:
        if (!link->found_input || !link->found_command || !link->found_response) {
            switch2_fail(link, "Switch 2 characteristics missing", 0);
            return;
        }
        if (!link->found_vibration) {
            printf("[switch2] %s: no vibration characteristic; rumble is off\n",
                   bd_addr_to_str(link->address));
        }
        gatt_client_listen_for_characteristic_value_updates(
            &link->input_listener, &switch2_on_gatt_event, link->handle, &link->input);
        gatt_client_listen_for_characteristic_value_updates(
            &link->response_listener, &switch2_on_gatt_event, link->handle, &link->response);
        link->step = SWITCH2_ENABLING_INPUT;
        status     = switch2_enable_notifications(link, &link->input);
        break;
    case SWITCH2_ENABLING_INPUT:
        link->step = SWITCH2_ENABLING_RESPONSES;
        status     = switch2_enable_notifications(link, &link->response);
        break;
    case SWITCH2_ENABLING_RESPONSES:
        link->step = SWITCH2_READY;
        switch2_announce(link);
        return;
    default:
        return;
    }
    if (status != ERROR_CODE_SUCCESS) {
        switch2_fail(link, "GATT request refused", status);
    }
}

static void switch2_on_notification(const uint8_t *packet)
{
    switch2_link_t *link = switch2_link_by_handle(gatt_event_notification_get_handle(packet));
    if (link == NULL || link->step != SWITCH2_READY) {
        return;
    }
    uint16_t value_handle = gatt_event_notification_get_value_handle(packet);
    uint16_t length       = gatt_event_notification_get_value_length(packet);
    if (value_handle == link->input.value_handle) {
        switch2_report[0] = SWITCH2_REPORT_STATE;
    } else if (value_handle == link->response.value_handle) {
        switch2_report[0] = SWITCH2_REPORT_RESPONSE;
    } else {
        return;
    }
    if (length > SWITCH2_REPORT_MAX - 1) {
        length = SWITCH2_REPORT_MAX - 1;
    }
    memcpy(switch2_report + 1, gatt_event_notification_get_value(packet), length);
    tunnel_node_device_report(TUNNEL_TRANSPORT_LE, (uint16_t)(SWITCH2_ID_FLAG | link->handle),
                              switch2_report, (uint16_t)(length + 1));
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void switch2_on_gatt_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                  uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    switch2_link_t *link;
    switch (hci_event_packet_get_type(packet)) {
    case GATT_EVENT_SERVICE_QUERY_RESULT:
        link = switch2_link_by_handle(gatt_event_service_query_result_get_handle(packet));
        if (link != NULL && link->step == SWITCH2_FINDING_SERVICE) {
            gatt_event_service_query_result_get_service(packet, &link->service);
            link->found_service = true;
        }
        break;
    case GATT_EVENT_CHARACTERISTIC_QUERY_RESULT:
        link = switch2_link_by_handle(gatt_event_characteristic_query_result_get_handle(packet));
        if (link != NULL && link->step == SWITCH2_FINDING_CHARACTERISTICS) {
            gatt_client_characteristic_t characteristic;
            gatt_event_characteristic_query_result_get_characteristic(packet, &characteristic);
            switch2_on_characteristic(link, &characteristic);
        }
        break;
    case GATT_EVENT_QUERY_COMPLETE: {
        link = switch2_link_by_handle(gatt_event_query_complete_get_handle(packet));
        if (link == NULL) {
            break;
        }
        uint8_t att_status = gatt_event_query_complete_get_att_status(packet);
        if (att_status != ATT_ERROR_SUCCESS) {
            switch2_fail(link, "GATT request failed", att_status);
            break;
        }
        switch2_next(link);
        break;
    }
    case GATT_EVENT_NOTIFICATION:
        switch2_on_notification(packet);
        break;
    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

bool switch2_on_advertisement(uint8_t address_type, const bd_addr_t address, const uint8_t *ad,
                              uint8_t ad_len, bool *connect)
{
    (void)address_type;
    *connect = false;
    ad_context_t context;
    for (ad_iterator_init(&context, ad_len, ad); ad_iterator_has_more(&context);
         ad_iterator_next(&context)) {
        if (ad_iterator_get_data_type(&context) != BLUETOOTH_DATA_TYPE_MANUFACTURER_SPECIFIC_DATA) {
            continue;
        }
        const uint8_t *data   = ad_iterator_get_data(&context);
        uint8_t        length = ad_iterator_get_data_len(&context);
        if (length < SWITCH2_AD_MIN_LEN || little_endian_read_16(data, 0) != SWITCH2_COMPANY ||
            little_endian_read_16(data, SWITCH2_AD_VENDOR_AT) != SWITCH2_VENDOR) {
            continue;
        }
        uint16_t product_id = little_endian_read_16(data, SWITCH2_AD_PRODUCT_AT);
        if (product_id < SWITCH2_PRODUCT_FIRST || product_id > SWITCH2_PRODUCT_LAST) {
            continue;
        }
        switch2_seen_t *seen = switch2_seen_add(address, product_id);
        // Its stored host, reversed: ours if it did Nintendo's pairing here.
        bd_addr_t host;
        reverse_bd_addr(data + SWITCH2_AD_HOST_AT, host);
        bd_addr_t local;
        gap_local_bd_addr(local);
        *connect = seen->claimed || switch2_is_known(address) || memcmp(host, local, BD_ADDR_LEN) == 0;
        return true;
    }
    return false;
}

bool switch2_is_ours(const bd_addr_t address)
{
    const switch2_seen_t *seen = switch2_seen_find(address);
    return (seen != NULL && seen->claimed) || switch2_is_known(address);
}

bool switch2_claim(const bd_addr_t address)
{
    switch2_seen_t *seen = switch2_seen_find(address);
    if (seen == NULL) {
        return false;
    }
    seen->claimed = true;
    switch2_remember(address);
    return true;
}

void switch2_connected(hci_con_handle_t handle, uint8_t address_type, const bd_addr_t address)
{
    switch2_link_t *link = NULL;
    for (int i = 0; i < SWITCH2_MAX_LINKS && link == NULL; i++) {
        if (!switch2_links[i].used) {
            link = &switch2_links[i];
        }
    }
    if (link == NULL) {
        gap_disconnect(handle);
        return;
    }
    memset(link, 0, sizeof *link);
    link->used         = true;
    link->handle       = handle;
    link->address_type = address_type;
    memcpy(link->address, address, BD_ADDR_LEN);
    const switch2_seen_t *seen = switch2_seen_find(address);
    link->product_id           = seen != NULL ? seen->product_id : 0;
    printf("[switch2] %s: %s connected (no pairing)\n", bd_addr_to_str(address),
           switch2_name(link->product_id));

    // The controller never asks for an interval itself.
    gap_update_connection_parameters(handle, SWITCH2_INTERVAL, SWITCH2_INTERVAL, 0,
                                     SWITCH2_TIMEOUT);
    // The GATT client exchanges the MTU first, so notifications come whole.
    link->step     = SWITCH2_FINDING_SERVICE;
    uint8_t status = gatt_client_discover_primary_services_by_uuid128(&switch2_on_gatt_event,
                                                                      handle, SWITCH2_SERVICE);
    if (status != ERROR_CODE_SUCCESS) {
        switch2_fail(link, "can't start GATT discovery", status);
    }
}

void switch2_disconnected(hci_con_handle_t handle, uint8_t reason)
{
    switch2_link_t *link = switch2_link_by_handle(handle);
    if (link == NULL) {
        return;
    }
    gatt_client_stop_listening_for_characteristic_value_updates(&link->input_listener);
    gatt_client_stop_listening_for_characteristic_value_updates(&link->response_listener);
    if (link->step == SWITCH2_READY) {
        tunnel_node_device_down(TUNNEL_TRANSPORT_LE, (uint16_t)(SWITCH2_ID_FLAG | handle), reason);
    }
    link->used = false;
}

void switch2_forget_all(void)
{
    void                *context = NULL;
    const btstack_tlv_t *tlv     = switch2_tlv(&context);
    if (tlv != NULL) {
        tlv->delete_tag(context, SWITCH2_KNOWN_TAG);
    }
    switch2_known_count = 0;
}

bool switch2_forget(const bd_addr_t address)
{
    bool            found = false;
    switch2_seen_t *seen  = switch2_seen_find(address);
    if (seen != NULL && seen->claimed) {
        seen->claimed = false;
        found         = true;
    }
    switch2_known_load();
    for (int i = 0; i < switch2_known_count; i++) {
        if (memcmp(switch2_known[i], address, BD_ADDR_LEN) != 0) {
            continue;
        }
        memmove(switch2_known[i], switch2_known[i + 1],
                (size_t)(switch2_known_count - i - 1) * BD_ADDR_LEN);
        switch2_known_count--;
        void                *context = NULL;
        const btstack_tlv_t *tlv     = switch2_tlv(&context);
        if (tlv != NULL) {
            if (switch2_known_count == 0) {
                tlv->delete_tag(context, SWITCH2_KNOWN_TAG);
            } else {
                tlv->store_tag(context, SWITCH2_KNOWN_TAG, (const uint8_t *)switch2_known,
                               (uint32_t)(switch2_known_count * BD_ADDR_LEN));
            }
        }
        found = true;
        break;
    }
    return found;
}

bool switch2_is_id(uint16_t id)
{
    return (id & SWITCH2_ID_FLAG) != 0;
}

const uint8_t *switch2_descriptor(uint16_t *length)
{
    *length = sizeof SWITCH2_DESCRIPTOR;
    return SWITCH2_DESCRIPTOR;
}

bool switch2_send_report(uint16_t id, uint8_t report_id, uint8_t *data, uint16_t length)
{
    switch2_link_t *link = switch2_link_by_handle((hci_con_handle_t)(id & ~SWITCH2_ID_FLAG));
    if (link == NULL || link->step != SWITCH2_READY) {
        return false;
    }
    const gatt_client_characteristic_t *target;
    if (report_id == SWITCH2_REPORT_COMMAND) {
        target = &link->command;
    } else if (report_id == SWITCH2_REPORT_VIBRATION && link->found_vibration) {
        target = &link->vibration;
    } else {
        return false;
    }
    return gatt_client_write_value_of_characteristic_without_response(
               link->handle, target->value_handle, length, data) == ERROR_CODE_SUCCESS;
}
