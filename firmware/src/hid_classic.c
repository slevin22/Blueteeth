/*
 * Classic Bluetooth HID host. See hid_classic.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "hid_classic.h"

#if BLUETEETH_AUDIO
#include "audio.h"
#endif

#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "bonds.h"
#include "btstack.h"
#include "classic_pending.h"
#include "name_cut.h"
#include "node_settings.h"
#include "pairing.h"
#include "report_log.h"
#include "room.h"
#include "tunnel_node.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    HID_CLASSIC_DESCRIPTOR_STORAGE = 6144, // report descriptors of all devices (8 × ~750 bytes)
    HID_CLASSIC_MAX_LINKS          = 9,    // matches MAX_NR_HCI_CONNECTIONS
    // Name bytes kept: the tunnel's 64, plus room for tunnel_node to see
    // where a cut-off UTF-8 character starts.
    HID_CLASSIC_NAME_MAX = 68,
    // How long a device's announcement waits for its name.
    HID_CLASSIC_NAME_WAIT_MS = 3000,
    // How long an unknown device let in (§17) has to ask to pair before
    // its link is dropped.
    HID_CLASSIC_UNKNOWN_WAIT_MS = 20000,
    // The same call and answer is in the service's log at most this often.
    HID_CLASSIC_SAY_AGAIN_MS = 60000,
    // Paired devices whose last call is remembered until it could be used.
    HID_CLASSIC_CALLS = 4,
    // A call this soon after one that failed is answered the other way.
    HID_CLASSIC_CALL_AGAIN_MS = 60000,
    // An accepted call has connected or failed by then: the adapter gives up
    // after about 5 s (Core 5.3, Vol 4, Part E, 6.7).
    HID_CLASSIC_CALL_WAIT_MS = 8000,
};

// Device ID profile 1.3 attributes (PnP Information record).
enum {
    HID_CLASSIC_DID_VENDOR_ID        = 0x0201,
    HID_CLASSIC_DID_PRODUCT_ID       = 0x0202,
    HID_CLASSIC_DID_VERSION          = 0x0203,
    HID_CLASSIC_DID_VENDOR_ID_SOURCE = 0x0205, // 0x0204 says which record is the primary one
};

// Remote name request: page scan repetition mode R1, no clock offset.
enum { HID_CLASSIC_PAGE_SCAN_R1 = 0x01 };
// The device ID record is 85 bytes (hid_classic_offer_service_list).
enum { HID_CLASSIC_DEVICE_ID_RECORD_SIZE = 128 };
#if !defined(HAVE_MALLOC) && (!defined(MAX_NR_SERVICE_RECORD_ITEMS) || MAX_NR_SERVICE_RECORD_ITEMS < 1)
#error "BTstack needs room for the node's own service record"
#endif

// What an unknown device asked while the owner is asked about it (§17): the
// request it waits on an answer to.
enum {
    HID_CLASSIC_HELD_NONE    = 0,
    HID_CLASSIC_HELD_PIN     = 1, // legacy PIN request
    HID_CLASSIC_HELD_CONFIRM = 2, // user confirmation (Just Works or a number)
    HID_CLASSIC_HELD_PASSKEY = 3, // the device's passkey, to type in
    HID_CLASSIC_HELD_SHOWN   = 4, // a passkey to type on the device (nothing to answer)
};

// Legacy (pre-2.1) devices that ask for a PIN almost always expect this one.
static const char HID_CLASSIC_LEGACY_PIN[] = "0000";
// Wii-family controllers (Wii Remote, Wii U Pro) name themselves so, and
// pair with a 6-byte binary PIN: the host's address, least significant byte
// first, when their sync button is used (research §8).
static const char HID_CLASSIC_WII_NAME[] = "Nintendo RVL-CNT-01";

// Every report on the interrupt channel starts with this DATA | INPUT header
// (HID profile 1.1.1, 3.1.1), which BTstack leaves in.
enum { HID_CLASSIC_INPUT_HEADER = 0xA1 };

// Report mode gives full reports, and HID devices start in it. In boot mode
// BTstack sends SET_PROTOCOL and drops the connection if the device refuses
// it, as Switch Joy-Con do. So when we connect it's only for a device with no
// HID SDP record (status UNSUPPORTED_FEATURE...): we try once more with it,
// after BTstack has cleared the failed connection away.
static const hid_protocol_mode_t HID_CLASSIC_PROTOCOL = HID_PROTOCOL_MODE_REPORT;
enum { HID_CLASSIC_FALLBACK_DELAY_MS = 200 };

// =============================================================================
// Types and state
// =============================================================================

// One ACL link, tracked to tell a stored-key reconnection from a new pairing,
// and to collect what the device is before it's announced: its report
// descriptor (from hid_host), Device ID (SDP) and name (remote name request).
typedef struct {
    bool             used;
    hci_con_handle_t handle;
    bd_addr_t        address;
    bool             paired_now;
    uint16_t         hid_cid; // 0 until the HID connection opens

    bool                                    descriptor_ready;
    bool                                    ids_done;
    bool                                    name_wanted; // name request not sent yet
    bool                                    name_done;
    bool                                    pin_pending; // PIN asked for before the name came
    bool                                    announced;
    bool                                    came_up; // announced at least once on this link
    bool                                    called;  // a paired device's own connection
    bool                                    encrypted;
    uint8_t                                 key_status; // why its key was refused, 0 if it wasn't
    bool                                    signal_ok; // passed (or skipped) the weak-link check
    // §17: an unknown device (no link key here) let in to ask the owner.
    bool                                    unknown;
    bool                                    allowed; // ...and the owner allowed it
    // Not let in as an incoming device, nor one we connected to: never paired.
    bool                                    refused;
    uint8_t                                 held;    // HID_CLASSIC_HELD_* waiting for the answer
    uint32_t                                held_value;
    uint32_t                                class_of_device; // from its connection request
    bool                                    audio; // it's announced as what plays sound (audio.h)
    tunnel_node_ids_t                       ids;
    char                                    name[HID_CLASSIC_NAME_MAX + 1];
    btstack_context_callback_registration_t sdp_request;
    btstack_timer_source_t                  name_timer;
    btstack_timer_source_t                  unknown_timer; // asks to pair in time, or is dropped
} hid_classic_link_t;

// A paired device's last call, until the device could be used.
typedef struct {
    bool                   used;
    bool                   waiting; // accepted, not connected or failed yet
    bool                   gentle;  // how it was answered (hid_classic_answer_call)
    bd_addr_t              address;
    uint32_t               since_ms;
    btstack_timer_source_t timer;
} hid_classic_call_t;

static hid_classic_call_t hid_classic_calls[HID_CLASSIC_CALLS];
#if BLUETEETH_ESP32
// Not static: its memory for that is full (docs/esp32.md). Allocated once, at
// start-up, and never freed.
static uint8_t *hid_classic_descriptors;
#else
static uint8_t hid_classic_descriptors[HID_CLASSIC_DESCRIPTOR_STORAGE];
#endif
static hid_classic_link_t hid_classic_links[HID_CLASSIC_MAX_LINKS];
static int                hid_classic_open;
// Devices whose connection requests we accepted, until their connections
// complete: their links are the incoming ones whose signal is checked
// (room.h), and whether each is an unknown device let in to ask the owner
// (§17), with the class of device from its request.
static classic_pending_t hid_classic_incoming;

// The one outgoing connection being retried with the boot fallback.
static bd_addr_t              hid_classic_fallback_address;
static bool                   hid_classic_fallback_pending;
static bool                   hid_classic_fallback_tried;
// `pair` is waiting for this device's connection, and the old link key goes when it is up (hid_classic_pair).
static bool                   hid_classic_fresh;
static bd_addr_t              hid_classic_fresh_address;
static btstack_timer_source_t hid_classic_fallback_timer;
// The link whose Device ID SDP query is running (BTstack runs one at a time).
static hid_classic_link_t *hid_classic_ids_link;
// Device ID attribute being reassembled from SDP's byte-at-a-time events.
static uint8_t                                hid_classic_attribute[8];
static uint16_t                               hid_classic_ids_events; // of any kind, in this query
static btstack_packet_callback_registration_t hid_classic_hci_registration;

// =============================================================================
// Helpers: link table
// =============================================================================

static hid_classic_link_t *hid_classic_link_by_handle(hci_con_handle_t handle)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        if (hid_classic_links[i].used && hid_classic_links[i].handle == handle) {
            return &hid_classic_links[i];
        }
    }
    return NULL;
}

static hid_classic_link_t *hid_classic_link_by_cid(uint16_t cid)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        if (hid_classic_links[i].used && hid_classic_links[i].hid_cid == cid) {
            return &hid_classic_links[i];
        }
    }
    return NULL;
}

static hid_classic_link_t *hid_classic_link_by_address(const bd_addr_t address)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        if (hid_classic_links[i].used &&
            memcmp(hid_classic_links[i].address, address, BD_ADDR_LEN) == 0) {
            return &hid_classic_links[i];
        }
    }
    return NULL;
}

static hid_classic_link_t *hid_classic_link_add(hci_con_handle_t handle, const bd_addr_t address)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        hid_classic_link_t *link = &hid_classic_links[i];
        if (!link->used) {
            link->used       = true;
            link->handle     = handle;
            link->paired_now = false;
            link->hid_cid    = 0;
            memcpy(link->address, address, BD_ADDR_LEN);
            link->descriptor_ready = false;
            link->ids_done         = false;
            link->name_wanted      = true;
            link->name_done        = false;
            link->pin_pending      = false;
            link->announced        = false;
            link->came_up          = false;
            link->called           = false;
            link->encrypted        = false;
            link->key_status       = ERROR_CODE_SUCCESS;
            link->signal_ok        = true;
            link->unknown          = false;
            link->allowed          = false;
            link->refused          = false;
            link->held             = HID_CLASSIC_HELD_NONE;
            link->held_value       = 0;
            link->class_of_device  = 0;
            link->audio            = false;
            memset(&link->ids, 0, sizeof link->ids);
            link->name[0] = '\0';
            return link;
        }
    }
    return NULL;
}

// =============================================================================
// Helpers: what the device is (Device ID and name), then announcing it
// =============================================================================

// A paired device that called this node couldn't be used: said in the
// service's log too, as otherwise it only seems not to wake up.
static void hid_classic_call_failed(const bd_addr_t address, const char *what, uint8_t status)
{
    char text[112];
    if (status != ERROR_CODE_SUCCESS) {
        snprintf(text, sizeof text, "%s called, but %s (0x%02x)", bd_addr_to_str(address), what, status);
    } else {
        snprintf(text, sizeof text, "%s called, but %s", bd_addr_to_str(address), what);
    }
    printf("[classic] %s\n", text);
#if BLUETEETH_USB_LINK
    tunnel_node_log(TUNNEL_LOG_WARNING, text);
#endif
}

static hid_classic_call_t *hid_classic_call_find(const bd_addr_t address)
{
    for (int i = 0; i < HID_CLASSIC_CALLS; i++) {
        if (hid_classic_calls[i].used &&
            memcmp(hid_classic_calls[i].address, address, BD_ADDR_LEN) == 0) {
            return &hid_classic_calls[i];
        }
    }
    return NULL;
}

// BTstack passes on nothing when an accepted call ends in some ways (a page
// timeout, say), so silence is said here.
static void hid_classic_on_call_timeout(btstack_timer_source_t *timer)
{
    hid_classic_call_t *call = btstack_run_loop_get_timer_context(timer);
    if (call->used && call->waiting) {
        call->waiting = false;
        hid_classic_call_failed(call->address, "the adapter never finished connecting", 0);
    }
}

// How to answer a paired device's call. Normally the node asks to be central
// in the answer itself, best for several devices at once. If the device's
// last call came to nothing, this one is answered the other way: the device
// stays central, as Linux does it, and the node asks for encryption itself.
// The two take turns. Returns whether this one is the gentle way.
static bool hid_classic_answer_call(const bd_addr_t address)
{
    uint32_t            now    = btstack_run_loop_get_time_ms();
    hid_classic_call_t *call   = hid_classic_call_find(address);
    bool                gentle = false;
    if (call != NULL) {
        gentle = !call->gentle && now - call->since_ms < HID_CLASSIC_CALL_AGAIN_MS;
    } else {
        call = &hid_classic_calls[0]; // a free one, else the oldest
        for (int i = 0; i < HID_CLASSIC_CALLS; i++) {
            if (!hid_classic_calls[i].used) {
                call = &hid_classic_calls[i];
                break;
            }
            if (now - hid_classic_calls[i].since_ms > now - call->since_ms) {
                call = &hid_classic_calls[i];
            }
        }
    }
    btstack_run_loop_remove_timer(&call->timer);
    call->used     = true;
    call->waiting  = true;
    call->gentle   = gentle;
    call->since_ms = now;
    memcpy(call->address, address, BD_ADDR_LEN);
    btstack_run_loop_set_timer_handler(&call->timer, &hid_classic_on_call_timeout);
    btstack_run_loop_set_timer_context(&call->timer, call);
    btstack_run_loop_set_timer(&call->timer, HID_CLASSIC_CALL_WAIT_MS);
    btstack_run_loop_add_timer(&call->timer);
    return gentle;
}

// The adapter finished a call, one way or the other.
static void hid_classic_call_answered(const bd_addr_t address)
{
    hid_classic_call_t *call = hid_classic_call_find(address);
    if (call != NULL) {
        call->waiting = false;
        btstack_run_loop_remove_timer(&call->timer);
    }
}

// Announces the device once its descriptor, Device ID and name are all in
// (the ID and name may have failed; it's announced without them then).
static void hid_classic_maybe_announce(hid_classic_link_t *link)
{
    if (!link->used || link->announced || !link->descriptor_ready || !link->ids_done ||
        !link->name_done || !link->signal_ok) {
        return;
    }
    if ((link->unknown && !link->allowed) || link->refused) {
        return; // never without the owner's yes (it can't get this far unpaired anyway)
    }
    link->announced = true;
    link->came_up   = true;
    hid_classic_call_t *call = hid_classic_call_find(link->address);
    if (call != NULL) {
        btstack_run_loop_remove_timer(&call->timer);
        call->used = false; // its way worked
    }
    btstack_run_loop_remove_timer(&link->name_timer);
#if BLUETEETH_AUDIO
    if (link->audio) {
        uint16_t       length;
        const uint8_t *descriptor = audio_descriptor(&length);
        tunnel_node_device_up(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID, 0, link->address,
                              &link->ids, link->name, descriptor, length);
        return;
    }
#endif
    uint16_t cid = link->hid_cid;
    tunnel_node_device_up(TUNNEL_TRANSPORT_CLASSIC, cid, 0, link->address, &link->ids, link->name,
                          hid_descriptor_storage_get_descriptor_data(cid),
                          hid_descriptor_storage_get_descriptor_len(cid));
}

// Answers a PIN request from `address`, whose name is `name` ("" if unknown).
static void hid_classic_answer_pin(const bd_addr_t address, const char *name)
{
    if (strncmp(name, HID_CLASSIC_WII_NAME, sizeof HID_CLASSIC_WII_NAME - 1) == 0) {
        bd_addr_t local;
        gap_local_bd_addr(local);
        uint8_t pin[BD_ADDR_LEN];
        reverse_bd_addr(local, pin);
        printf("[classic] %s (%s) asked for a PIN; answering with our address (Wii pairing)\n",
               bd_addr_to_str(address), name);
        gap_pin_code_response_binary(address, pin, sizeof pin);
        return;
    }
    printf("[classic] %s asked for a legacy PIN; answering %s\n", bd_addr_to_str(address),
           HID_CLASSIC_LEGACY_PIN);
    gap_pin_code_response(address, HID_CLASSIC_LEGACY_PIN);
}

// Sends the next waiting remote name request. BTstack runs one at a time, so
// this is called again whenever one completes.
static void hid_classic_request_names(void)
{
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        hid_classic_link_t *link = &hid_classic_links[i];
        if (!link->used || !link->name_wanted) {
            continue;
        }
        if (gap_remote_name_request(link->address, HID_CLASSIC_PAGE_SCAN_R1, 0) == 0) {
            link->name_wanted = false;
        }
        return; // one at a time, sent or not
    }
}

static void hid_classic_on_name_timeout(btstack_timer_source_t *timer)
{
    hid_classic_link_t *link = btstack_run_loop_get_timer_context(timer);
    if (link->used && !link->name_done) {
        printf("[classic] %s: no name in time; announcing without one\n",
               bd_addr_to_str(link->address));
        link->name_wanted = false;
        link->name_done   = true;
        if (link->pin_pending) {
            link->pin_pending = false;
            hid_classic_answer_pin(link->address, "");
        }
        hid_classic_maybe_announce(link);
    }
}

static void hid_classic_on_name(const uint8_t *packet)
{
    bd_addr_t address;
    hci_event_remote_name_request_complete_get_bd_addr(packet, address);
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL && !link->name_done) {
        if (hci_event_remote_name_request_complete_get_status(packet) == ERROR_CODE_SUCCESS) {
            const char *name   = hci_event_remote_name_request_complete_get_remote_name(packet);
            size_t      length = strnlen(name, HID_CLASSIC_NAME_MAX);
            memcpy(link->name, name, length);
            link->name[length] = '\0';
        }
        link->name_done = true;
        if (link->pin_pending) {
            link->pin_pending = false;
            hid_classic_answer_pin(link->address, link->name);
        }
        hid_classic_maybe_announce(link);
    }
    hid_classic_request_names();
}

// Without IDs a controller may be taken for a plain gamepad: said in the
// service's log, with how much came, so "it has none" can be told from "the
// query failed" and from an answer this node didn't understand.
static void hid_classic_say_no_ids(const bd_addr_t address, uint8_t status)
{
    char text[112];
    snprintf(text, sizeof text, "%s: no vendor and product ID (status 0x%02x, %u bytes answered)",
             bd_addr_to_str(address), status, (unsigned)(hid_classic_ids_events > 0 ? hid_classic_ids_events - 1 : 0));
    printf("[classic] %s\n", text);
#if BLUETEETH_USB_LINK
    tunnel_node_log(TUNNEL_LOG_WARNING, text);
#endif
}

// Device ID record answers, one attribute byte at a time.
static void hid_classic_on_sdp_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                     uint16_t size)
{
    (void)packet_type;
    (void)channel;
    (void)size;
    hid_classic_link_t *link = hid_classic_ids_link;
    if (link == NULL) {
        return;
    }
    hid_classic_ids_events++;
    switch (hci_event_packet_get_type(packet)) {
    // One byte of a value. The getters say "byte", but BTstack sends no
    // SDP_EVENT_QUERY_ATTRIBUTE_BYTE.
    case SDP_EVENT_QUERY_ATTRIBUTE_VALUE: {
        if (sdp_event_query_attribute_byte_get_record_id(packet) != 0) {
            break; // only the primary record
        }
        uint16_t offset = sdp_event_query_attribute_byte_get_data_offset(packet);
        uint16_t length = sdp_event_query_attribute_byte_get_attribute_length(packet);
        if (length > sizeof hid_classic_attribute) {
            break;
        }
        hid_classic_attribute[offset] = sdp_event_query_attribute_byte_get_data(packet);
        if (offset + 1 != length) {
            break;
        }
        uint16_t value;
        if (!de_element_get_uint16(hid_classic_attribute, &value)) {
            break;
        }
        switch (sdp_event_query_attribute_byte_get_attribute_id(packet)) {
        case HID_CLASSIC_DID_VENDOR_ID:
            link->ids.vendor_id = value;
            break;
        case HID_CLASSIC_DID_PRODUCT_ID:
            link->ids.product_id = value;
            break;
        case HID_CLASSIC_DID_VERSION:
            link->ids.version = value;
            break;
        case HID_CLASSIC_DID_VENDOR_ID_SOURCE:
            link->ids.source = (uint8_t)value;
            break;
        default:
            break;
        }
        break;
    }
    case SDP_EVENT_QUERY_COMPLETE:
        hid_classic_ids_link = NULL;
        if (link->ids.source != TUNNEL_ID_SOURCE_SIG && link->ids.source != TUNNEL_ID_SOURCE_USB) {
            memset(&link->ids, 0, sizeof link->ids); // none, or a source we don't know
        }
        printf("[classic] %s: IDs %04x:%04x v%04x (source %u)\n", bd_addr_to_str(link->address),
               link->ids.vendor_id, link->ids.product_id, link->ids.version,
               (unsigned)link->ids.source);
        if (link->ids.source == 0) {
            hid_classic_say_no_ids(link->address, sdp_event_query_complete_get_status(packet));
        }
        link->ids_done = true;
        hid_classic_maybe_announce(link);
        break;
    default:
        break;
    }
}

// SDP is free: query this link's Device ID record.
static void hid_classic_start_ids_query(void *context)
{
    hid_classic_link_t *link = context;
    if (!link->used || link->ids_done) {
        return;
    }
    hid_classic_ids_link   = link;
    hid_classic_ids_events = 0;
    uint8_t status = sdp_client_query_uuid16(&hid_classic_on_sdp_event, link->address,
                                             BLUETOOTH_SERVICE_CLASS_PNP_INFORMATION);
    if (status != ERROR_CODE_SUCCESS) {
        hid_classic_say_no_ids(link->address, status);
        hid_classic_ids_link = NULL;
        link->ids_done       = true;
        hid_classic_maybe_announce(link);
    }
}

// The report descriptor is in: read the Device ID (queued behind any other
// SDP query, such as another device's descriptor) and wait for the name.
static void hid_classic_descriptor_ready(hid_classic_link_t *link)
{
    link->descriptor_ready     = true;
    link->sdp_request.callback = &hid_classic_start_ids_query;
    link->sdp_request.context  = link;
    if (sdp_client_register_query_callback(&link->sdp_request) != ERROR_CODE_SUCCESS) {
        link->ids_done = true;
    }
    if (!link->name_done) {
        btstack_run_loop_remove_timer(&link->name_timer); // never in the list twice
        btstack_run_loop_set_timer_handler(&link->name_timer, &hid_classic_on_name_timeout);
        btstack_run_loop_set_timer_context(&link->name_timer, link);
        btstack_run_loop_set_timer(&link->name_timer, HID_CLASSIC_NAME_WAIT_MS);
        btstack_run_loop_add_timer(&link->name_timer);
    }
    hid_classic_maybe_announce(link);
}

static void hid_classic_mark_pairing(const bd_addr_t address)
{
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL) {
        link->paired_now = true;
    }
}

// Whether a confirmation request is a number for the user to compare, not
// Just Works: the device can show it and answer yes or no, and one side asked
// for protection against a man in the middle (Core 5.3, Vol 3, Part C, 5.2.2.6).
static bool hid_classic_is_comparison(const bd_addr_t address)
{
    bd_addr_t         target;
    memcpy(target, address, BD_ADDR_LEN);
    hci_connection_t *link = hci_connection_for_bd_addr_and_type(target, BD_ADDR_TYPE_ACL);
    return link != NULL && link->io_cap_response_io == SSP_IO_CAPABILITY_DISPLAY_YES_NO &&
           (link->io_cap_response_auth_req & 1) != 0;
}

// Whether a link key for `address` is stored here.
static bool hid_classic_is_bonded(const bd_addr_t address)
{
    bond_record_t record;
    bool          bonded = bonds_classic_record(address, &record);
    memset(&record, 0, sizeof record); // holds a key
    return bonded;
}

// Says no to what `address` asked (HID_CLASSIC_HELD_*).
static void hid_classic_refuse(const bd_addr_t address, uint8_t what)
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    if (what == HID_CLASSIC_HELD_PIN) {
        gap_pin_code_negative(target);
    } else if (what == HID_CLASSIC_HELD_CONFIRM) {
        gap_ssp_confirmation_negative(target);
    } else if (what == HID_CLASSIC_HELD_PASSKEY) {
        gap_ssp_passkey_negative(target);
    }
}

// An unknown device let in (§17) that hasn't asked to pair in time: dropped.
static void hid_classic_on_unknown_timeout(btstack_timer_source_t *timer)
{
    hid_classic_link_t *link = btstack_run_loop_get_timer_context(timer);
    if (link->used && link->unknown && !link->allowed && link->held == HID_CLASSIC_HELD_NONE) {
        printf("[classic] %s didn't ask to pair; dropped\n", bd_addr_to_str(link->address));
        gap_disconnect(link->handle);
    }
}

#if BLUETEETH_PC && !BLUETEETH_USB_LINK
// A PC build without the service link has nothing to start a pairing, so the console's `pair` stands in for it: the
// device it names is expected, as pairing_expects() says for one paired from the window, until the next `pair`. With
// the link, pairing depends on pairing_expects() alone.
static bd_addr_t hid_classic_console_target;
static bool      hid_classic_console_target_set;

static bool hid_classic_expects(const uint8_t address[6])
{
    return pairing_expects(address) ||
           (hid_classic_console_target_set && memcmp(address, hid_classic_console_target, BD_ADDR_LEN) == 0);
}
#else
#define hid_classic_expects(address) pairing_expects(address)
#endif

// An unknown device asks to pair (§17): `what` (HID_CLASSIC_HELD_*) waits
// while the owner is asked. Returns true if the caller mustn't answer it:
// held, or refused here and now. False: not an unknown device, or allowed.
static bool hid_classic_hold(const bd_addr_t address, uint8_t what, uint32_t value)
{
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    // A link not tracked here (the table full), or one not let in: it never
    // pairs, unless it's the device being paired from the window.
    if ((link == NULL || link->refused) && !hid_classic_expects(address)) {
        hid_classic_refuse(address, what);
        if (link != NULL) {
            gap_disconnect(link->handle);
        }
        return true;
    }
    // A device paired here that wants new keys has lost its own, or is another
    // one using its address, which would then replace the real one's key. So it
    // is treated as an unknown device. Pairing it from the window is expected
    // and doesn't come here; a device in use has no reason to pair again.
    if (link != NULL && !link->unknown && !link->refused && !hid_classic_expects(address)) {
        if (link->announced || !pairing_unknown_may_ask(address)) {
            printf("[classic] %s is paired here but asks to pair anew; refused (pair it from the "
                   "window if it lost its pairing)\n",
                   bd_addr_to_str(address));
            hid_classic_refuse(address, what);
            gap_disconnect(link->handle);
            return true;
        }
        link->unknown = true;
    }
    if (link == NULL || !link->unknown || link->allowed) {
        return false;
    }
    btstack_run_loop_remove_timer(&link->unknown_timer); // it asked
    bool asked       = link->held != HID_CLASSIC_HELD_NONE;
    link->held       = what;
    link->held_value = value;
    if (asked) {
        return true; // still waiting; the latest request is the one answered
    }
    // The name as far as it's known.
    size_t length = name_cut(link->name, strnlen(link->name, sizeof link->name), TUNNEL_MAX_NAME);
    tunnel_unknown_device_t device = {
        .transport       = TUNNEL_TRANSPORT_CLASSIC,
        .class_of_device = link->class_of_device,
        .name_length     = (uint8_t)length,
        .name            = link->name,
    };
    memcpy(device.address, link->address, BD_ADDR_LEN);
    if (!pairing_unknown_ask(&device)) {
        hid_classic_unknown_answer(link->address, false);
    }
    return true;
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

// A device called this node. Nodes share an address, so the one that answers
// may not be the one it's expected on: the service's log says which it was,
// once a minute for the same device and answer.
static void hid_classic_say_call(const bd_addr_t address, const char *answer)
{
    static bd_addr_t   last_address;
    static const char *last_answer;
    static uint32_t    last_ms;
    char               text[96];
    snprintf(text, sizeof text, "%s called: %s", bd_addr_to_str(address), answer);
    printf("[classic] %s\n", text);
    uint32_t now = btstack_run_loop_get_time_ms();
    if (last_answer == answer && memcmp(last_address, address, BD_ADDR_LEN) == 0 &&
        now - last_ms < HID_CLASSIC_SAY_AGAIN_MS) {
        return;
    }
    memcpy(last_address, address, BD_ADDR_LEN);
    last_answer = answer;
    last_ms     = now;
#if BLUETEETH_USB_LINK
    tunnel_node_log(TUNNEL_LOG_INFO, text);
#endif
}

static int hid_classic_accept_connection(bd_addr_t address, hci_link_type_t link_type)
{
    if (link_type != HCI_LINK_TYPE_ACL) {
        return 1;
    }
    if (!node_settings_device_allowed()) {
        printf("[classic] %s: refused, the node holds its most devices\n",
               bd_addr_to_str(address));
        return 0;
    }
    // Dropped for a weak link, or handed off, a moment ago: let it reach
    // another node (room.h). Only for a while: then it's accepted again.
    if (room_refusing(TUNNEL_TRANSPORT_CLASSIC, address)) {
        return 0;
    }
    // Dropped to be paired afresh: the pairing connects to it.
    if (pairing_letting_go(address)) {
        return 0;
    }
#if BLUETEETH_AUDIO
    // Another one plays here: it may try another node.
    if (audio_refuses(address)) {
        return 0;
    }
#endif
    // Not paired here (§17): refused, unless the owner is to be asked, in
    // which case it's let in and held when it asks to pair.
    bool unknown = !hid_classic_is_bonded(address) && !hid_classic_expects(address);
    if (unknown && !pairing_unknown_may_ask(address)) {
        hid_classic_say_call(address, "refused, not paired here");
        return 0;
    }
    if (!classic_pending_add(&hid_classic_incoming, address, unknown,
                             btstack_run_loop_get_time_ms())) {
        printf("[classic] %s: refused, too many connections starting\n", bd_addr_to_str(address));
        return 0;
    }
    bool gentle = !unknown && hid_classic_answer_call(address);
    // BTstack reads this when it sends the answer, right after this.
    hci_set_master_slave_policy(gentle ? HCI_ROLE_SLAVE : HCI_ROLE_MASTER);
    hid_classic_say_call(address, gentle ? "let in, staying peripheral (its last call failed)"
                                         : "let in");
    return 1;
}

static void hid_classic_on_encryption(const uint8_t *packet)
{
    hci_con_handle_t    handle = hci_event_encryption_change_get_connection_handle(packet);
    hid_classic_link_t *link   = hid_classic_link_by_handle(handle);
    if (link == NULL) {
        return; // an LE link; hid_le reports those
    }
    if (hci_event_encryption_change_get_status(packet) != ERROR_CODE_SUCCESS ||
        !hci_event_encryption_change_get_encryption_enabled(packet)) {
        printf("[classic] %s: encryption failed (status 0x%02x)\n", bd_addr_to_str(link->address),
               hci_event_encryption_change_get_status(packet));
        return;
    }
    link->encrypted = true;
    printf("[classic] %s: encrypted %s\n", bd_addr_to_str(link->address),
           link->paired_now ? "after a NEW pairing" : "with a STORED link key (no pairing)");
#if BLUETEETH_AUDIO
    if (audio_is_class(link->class_of_device) && !link->refused) {
        audio_link_ready(link->address);
    }
#endif
}

static void hid_classic_on_mode_change(const uint8_t *packet)
{
    hid_classic_link_t *link = hid_classic_link_by_handle(hci_event_mode_change_get_handle(packet));
    if (link == NULL) {
        return;
    }
    // Mode 0 = active, 2 = sniff; interval in 0.625 ms slots (Core 5.3,
    // Vol 4, Part E, 7.7.20). In sniff the device can only send once per
    // interval, so it bounds the report rate.
    uint8_t  mode     = hci_event_mode_change_get_mode(packet);
    uint16_t interval = hci_event_mode_change_get_interval(packet);
    printf("[classic] %s: %s mode, interval %u.%03u ms\n", bd_addr_to_str(link->address),
           mode == 0 ? "active" : (mode == 2 ? "sniff" : "other"),
           (unsigned)(interval * 625 / 1000), (unsigned)(interval * 625 % 1000));
}

static void hid_classic_on_hci_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                     uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET) {
        return;
    }

    bd_addr_t address;
    switch (hci_event_packet_get_type(packet)) {
    case BTSTACK_EVENT_STATE:
        if (btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
            hid_classic_fresh = false; // the radio went off: a pairing that was waiting is over
        }
        break;

    case HCI_EVENT_CONNECTION_REQUEST:
        // After the filter above: the class of device, for asking the owner.
        hci_event_connection_request_get_bd_addr(packet, address);
        classic_pending_set_class(&hid_classic_incoming, address,
                                  hci_event_connection_request_get_class_of_device(packet));
        break;

    case HCI_EVENT_CONNECTION_COMPLETE: {
        hci_event_connection_complete_get_bd_addr(packet, address);
        // A device reconnecting to us: check its signal before announcing
        // it (room.h). Not our own connections (pairing).
        classic_pending_entry_t entry;
        bool incoming = classic_pending_take(&hid_classic_incoming, address,
                                             btstack_run_loop_get_time_ms(), &entry);
        bool fresh = hid_classic_fresh && memcmp(address, hid_classic_fresh_address, BD_ADDR_LEN) == 0;
        if (fresh) {
            hid_classic_fresh = false; // this attempt's connection is over, one way or the other
        }
        hid_classic_call_answered(address);
        if (hci_event_connection_complete_get_status(packet) != ERROR_CODE_SUCCESS) {
            if (incoming && !entry.unknown) {
                hid_classic_call_failed(address, "the connection failed",
                                        hci_event_connection_complete_get_status(packet));
            }
            pairing_failed(address, hci_event_connection_complete_get_status(packet));
            break;
        }
        if (fresh) {
            // Before the device asks for the key: it's the new pairing's turn.
            gap_drop_link_key_for_bd_addr(address);
        }
        hci_con_handle_t    handle = hci_event_connection_complete_get_connection_handle(packet);
        hid_classic_link_t *link   = hid_classic_link_add(handle, address);
        if (link == NULL) {
            // Can't be tracked, so can't be held for the owner: dropped.
            printf("[classic] %s: dropped, no room to track its link\n", bd_addr_to_str(address));
            gap_disconnect(handle);
            break;
        }
        if (incoming) {
            link->class_of_device = entry.class_of_device;
            link->called          = !entry.unknown;
        }
        const hid_classic_call_t *call = hid_classic_call_find(address);
        if (link->called && call != NULL && call->gentle) {
            gap_request_security_level(handle, LEVEL_2);
        }
        if (incoming && entry.unknown) {
            link->unknown = true;
            printf("[classic] %s isn't paired here; the owner is asked if it pairs\n",
                   bd_addr_to_str(address));
            btstack_run_loop_set_timer_handler(&link->unknown_timer,
                                               &hid_classic_on_unknown_timeout);
            btstack_run_loop_set_timer_context(&link->unknown_timer, link);
            btstack_run_loop_set_timer(&link->unknown_timer, HID_CLASSIC_UNKNOWN_WAIT_MS);
            btstack_run_loop_add_timer(&link->unknown_timer);
        } else if (!incoming && !hid_classic_expects(address) && !hid_classic_is_bonded(address)) {
            // Not a request we accepted (or it went stale), nor our own
            // connection to a device being paired: it may not pair.
            link->refused = true;
            printf("[classic] %s: not let in as a device to ask about; dropped\n",
                   bd_addr_to_str(address));
            gap_disconnect(handle);
        }
#if BLUETEETH_AUDIO
        // Headphones turned away for their signal may not try again.
        bool checked = !audio_is_class(link->class_of_device);
#else
        bool checked = true;
#endif
        if (incoming && checked && room_classic_check_start(handle, address)) {
            link->signal_ok = false;
        }
        pairing_connected(address, handle);
        hid_classic_request_names();
        break;
    }

    case HCI_EVENT_REMOTE_NAME_REQUEST_COMPLETE:
        hid_classic_on_name(packet);
        break;

    case HCI_EVENT_PIN_CODE_REQUEST: {
        hci_event_pin_code_request_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        if (hid_classic_hold(address, HID_CLASSIC_HELD_PIN, 0)) {
            break;
        }
        // The PIN depends on what the device is: wait for its name if the
        // request for it (sent at connection) hasn't come back yet.
        hid_classic_link_t *link = hid_classic_link_by_address(address);
        if (link != NULL && !link->name_done) {
            link->pin_pending = true;
        } else {
            hid_classic_answer_pin(address, link != NULL ? link->name : "");
        }
        break;
    }

    case HCI_EVENT_USER_CONFIRMATION_REQUEST:
        // A real number to compare goes to the window when it's pairing this
        // device; Just Works, and everything else, is accepted here.
        hci_event_user_confirmation_request_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        if (hid_classic_hold(address, HID_CLASSIC_HELD_CONFIRM,
                             hci_event_user_confirmation_request_get_numeric_value(packet))) {
            break;
        }
        if (!hid_classic_is_comparison(address) ||
            !pairing_prompt(address, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_CONFIRM,
                            hci_event_user_confirmation_request_get_numeric_value(packet))) {
            gap_ssp_confirmation_response(address);
        }
        break;

    case HCI_EVENT_USER_PASSKEY_REQUEST:
        // Only the window can type the device's passkey in.
        hci_event_user_passkey_request_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        if (hid_classic_hold(address, HID_CLASSIC_HELD_PASSKEY, 0)) {
            break;
        }
        if (!pairing_prompt(address, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_ENTER_PASSKEY, 0)) {
            printf("[classic] %s wants a passkey typed in; pair it from the window\n",
                   bd_addr_to_str(address));
            gap_ssp_passkey_negative(address);
        }
        break;

    case HCI_EVENT_USER_PASSKEY_NOTIFICATION:
        hci_event_user_passkey_notification_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        if (hid_classic_hold(address, HID_CLASSIC_HELD_SHOWN,
                             hci_event_user_passkey_notification_get_numeric_value(packet))) {
            break;
        }
        printf("[classic] %s has a passkey to type on it\n", bd_addr_to_str(address));
        report_log_private("[classic] type %06" PRIu32 " on the keyboard, then press Enter",
                           hci_event_user_passkey_notification_get_numeric_value(packet));
        pairing_prompt(address, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_SHOW_PASSKEY,
                       hci_event_user_passkey_notification_get_numeric_value(packet));
        break;

    case HCI_EVENT_SIMPLE_PAIRING_COMPLETE:
        hci_event_simple_pairing_complete_get_bd_addr(packet, address);
        hid_classic_mark_pairing(address);
        printf("[classic] %s: pairing %s (status 0x%02x)\n", bd_addr_to_str(address),
               hci_event_simple_pairing_complete_get_status(packet) == ERROR_CODE_SUCCESS
                   ? "complete"
                   : "failed",
               hci_event_simple_pairing_complete_get_status(packet));
        if (hci_event_simple_pairing_complete_get_status(packet) != ERROR_CODE_SUCCESS) {
            pairing_failed(address, hci_event_simple_pairing_complete_get_status(packet));
        }
        break;

    case HCI_EVENT_AUTHENTICATION_COMPLETE: {
        hid_classic_link_t *link = hid_classic_link_by_handle(
            hci_event_authentication_complete_get_connection_handle(packet));
        if (link != NULL) {
            link->key_status = hci_event_authentication_complete_get_status(packet);
        }
        break;
    }

    case HCI_EVENT_ENCRYPTION_CHANGE:
        hid_classic_on_encryption(packet);
        break;

    case HCI_EVENT_MODE_CHANGE:
        hid_classic_on_mode_change(packet);
        break;

    case HCI_EVENT_DISCONNECTION_COMPLETE: {
        hid_classic_link_t *link = hid_classic_link_by_handle(
            hci_event_disconnection_complete_get_connection_handle(packet));
        bool checking = room_classic_link_gone(
            hci_event_disconnection_complete_get_connection_handle(packet));
        if (link != NULL && link->unknown && !link->allowed) {
            pairing_unknown_gone(link->address);
        }
        // Not a link dropped for its signal, which room.c reports.
        if (link != NULL && link->called && !link->came_up && (link->signal_ok || checking)) {
            if (link->key_status != ERROR_CODE_SUCCESS) {
                hid_classic_call_failed(link->address, "its key was refused", link->key_status);
            } else {
                hid_classic_call_failed(link->address,
                                        link->encrypted ? "its link ended before it could be used"
                                                        : "its link ended before it was encrypted",
                                        hci_event_disconnection_complete_get_reason(packet));
            }
        }
        if (link != NULL) {
            link->used = false;
#if BLUETEETH_AUDIO
            audio_link_gone(link->address);
#endif
            btstack_run_loop_remove_timer(&link->name_timer);
            btstack_run_loop_remove_timer(&link->unknown_timer);
        }
        hid_classic_request_names(); // a request for it may have been refused
        break;
    }

    default:
        break;
    }
}

static void hid_classic_on_fallback_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    hid_classic_fallback_pending = false;
    uint16_t cid                 = 0;
    uint8_t  status = hid_host_connect(hid_classic_fallback_address,
                                       HID_PROTOCOL_MODE_BOOT, &cid);
    printf("[classic] %s: trying again in boot mode (%s)\n",
           bd_addr_to_str(hid_classic_fallback_address),
           status == ERROR_CODE_SUCCESS ? "connecting" : "can't start");
    if (status != ERROR_CODE_SUCCESS) {
        pairing_failed(hid_classic_fallback_address, status);
    }
}

// An outgoing report-mode connection failed because the device has no HID
// SDP record: try once more with the boot fallback. Returns whether it will.
static bool hid_classic_maybe_fall_back(const bd_addr_t address, uint8_t status, bool incoming)
{
    if (incoming || status != ERROR_CODE_UNSUPPORTED_FEATURE_OR_PARAMETER_VALUE ||
        hid_classic_fallback_tried || hid_classic_fallback_pending) {
        return false;
    }
    hid_classic_fallback_tried   = true;
    hid_classic_fallback_pending = true;
    memcpy(hid_classic_fallback_address, address, BD_ADDR_LEN);
    btstack_run_loop_set_timer_handler(&hid_classic_fallback_timer, &hid_classic_on_fallback_timer);
    btstack_run_loop_set_timer(&hid_classic_fallback_timer, HID_CLASSIC_FALLBACK_DELAY_MS);
    btstack_run_loop_add_timer(&hid_classic_fallback_timer);
    pairing_retrying(address);
    return true;
}

static void hid_classic_on_hid_event(uint8_t packet_type, uint16_t channel, uint8_t *packet,
                                     uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_HID_META) {
        return;
    }

    bd_addr_t           address;
    uint16_t            cid;
    uint8_t             status;
    hid_classic_link_t *link;
    switch (hci_event_hid_meta_get_subevent_code(packet)) {
    case HID_SUBEVENT_INCOMING_CONNECTION:
        hid_subevent_incoming_connection_get_address(packet, address);
        status = hid_subevent_incoming_connection_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[classic] %s: couldn't take its connection (status 0x%02x)\n",
                   bd_addr_to_str(address), status);
            break;
        }
        printf("[classic] %s is connecting; accepting\n", bd_addr_to_str(address));
        hid_host_accept_connection(hid_subevent_incoming_connection_get_hid_cid(packet),
                                   HID_CLASSIC_PROTOCOL);
        break;

    case HID_SUBEVENT_CONNECTION_OPENED:
        hid_subevent_connection_opened_get_bd_addr(packet, address);
        status = hid_subevent_connection_opened_get_status(packet);
        if (status != ERROR_CODE_SUCCESS) {
            printf("[classic] %s: HID connection failed (status 0x%02x)\n", bd_addr_to_str(address),
                   status);
            link = hid_classic_link_by_address(address);
            if (link != NULL && link->hid_cid != 0 &&
                link->hid_cid == hid_subevent_connection_opened_get_hid_cid(packet)) {
                // A device that connected to us and was reported open, but
                // whose HID record then couldn't be read. BTstack has
                // forgotten it without closing its channels, and won't say it
                // closed: count it out here, and end the link so the device
                // can start again.
                if (hid_classic_open > 0) {
                    hid_classic_open--;
                }
                report_log_forget("classic", link->hid_cid);
                link->hid_cid = 0;
                gap_disconnect(link->handle);
            }
            if (!hid_classic_maybe_fall_back(address, status,
                                             hid_subevent_connection_opened_get_incoming(packet))) {
                pairing_failed(address, status);
            }
            break;
        }
        hid_classic_open++;
        cid  = hid_subevent_connection_opened_get_hid_cid(packet);
        link = hid_classic_link_by_address(address);
        if (link != NULL) {
            link->hid_cid = cid;
        }
        printf("[classic] %s: HID connected (%s, id %u)\n", bd_addr_to_str(address),
               hid_subevent_connection_opened_get_incoming(packet) ? "device reconnected"
                                                                   : "we connected",
               (unsigned)cid);
        pairing_secured(address);
        break;

    case HID_SUBEVENT_DESCRIPTOR_AVAILABLE:
        cid    = hid_subevent_descriptor_available_get_hid_cid(packet);
        status = hid_subevent_descriptor_available_get_status(packet);
        printf("[classic] id %u: report descriptor %u bytes (status 0x%02x)\n", (unsigned)cid,
               (unsigned)hid_descriptor_storage_get_descriptor_len(cid), status);
        link = hid_classic_link_by_cid(cid);
        if (status == ERROR_CODE_SUCCESS && link != NULL) {
            hid_classic_descriptor_ready(link);
        }
        break;

    case HID_SUBEVENT_REPORT: {
        cid                   = hid_subevent_report_get_hid_cid(packet);
        const uint8_t *report = hid_subevent_report_get_report(packet);
        uint16_t       length = hid_subevent_report_get_report_len(packet);
        report_log_report("classic", cid, report, length);
        if (length > 1 && report[0] == HID_CLASSIC_INPUT_HEADER) {
            tunnel_node_device_report(TUNNEL_TRANSPORT_CLASSIC, cid, report + 1, length - 1);
        }
        break;
    }

    case HID_SUBEVENT_GET_REPORT_RESPONSE: {
        cid = hid_subevent_get_report_response_get_hid_cid(packet);
        uint8_t status;
        switch (hid_subevent_get_report_response_get_handshake_status(packet)) {
        case HID_HANDSHAKE_PARAM_TYPE_SUCCESSFUL:
            status = TUNNEL_REPLY_OK;
            break;
        case HID_HANDSHAKE_PARAM_TYPE_NOT_READY:
            status = TUNNEL_REPLY_BUSY;
            break;
        case HID_HANDSHAKE_PARAM_TYPE_ERR_INVALID_REPORT_ID:
            status = TUNNEL_REPLY_NO_SUCH;
            break;
        default:
            status = TUNNEL_REPLY_REFUSED;
            break;
        }
        // The report as the device sent it, after the HIDP header: report
        // ID first if it uses IDs.
        tunnel_node_device_got_report(TUNNEL_TRANSPORT_CLASSIC, cid, status,
                                      hid_subevent_get_report_response_get_report(packet),
                                      hid_subevent_get_report_response_get_report_len(packet));
        break;
    }

    case HID_SUBEVENT_CONNECTION_CLOSED:
        cid = hid_subevent_connection_closed_get_hid_cid(packet);
        if (hid_classic_open > 0) {
            hid_classic_open--;
        }
        report_log_forget("classic", cid);
        tunnel_node_device_down(TUNNEL_TRANSPORT_CLASSIC, cid, 0);
        link = hid_classic_link_by_cid(cid);
        if (link != NULL) {
            // The device may open HID again on the same link: it's announced
            // again then, once its descriptor is in.
            link->hid_cid          = 0;
            link->descriptor_ready = false;
            link->announced        = false;
            btstack_run_loop_remove_timer(&link->name_timer);
        }
        printf("[classic] id %u: HID disconnected\n", (unsigned)cid);
        break;

    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

/// The node's own service list, with what every computer has in it: a device
/// ID. Some devices look at it when they reconnect, before anything else: a
/// DualSense hangs up at once if it can't.
static void hid_classic_offer_service_list(void)
{
    static uint8_t record[HID_CLASSIC_DEVICE_ID_RECORD_SIZE];
    sdp_init();
    device_id_create_sdp_record(record, sdp_create_service_record_handle(),
                                DEVICE_ID_VENDOR_ID_SOURCE_BLUETOOTH,
                                BLUETOOTH_COMPANY_ID_BLUEKITCHEN_GMBH, 1, 1);
    btstack_assert(de_get_len(record) <= sizeof record);
    uint8_t status = sdp_register_service(record);
    if (status != ERROR_CODE_SUCCESS) {
        printf("Device ID not offered: status 0x%02x\n", status);
    }
#if BLUETEETH_AUDIO
    audio_init();
#endif
}

void hid_classic_init(void)
{
#if BLUETEETH_ESP32
    hid_classic_descriptors = calloc(1, HID_CLASSIC_DESCRIPTOR_STORAGE);
    if (hid_classic_descriptors == NULL) {
        abort(); // nothing else runs yet: it can't be short of memory
    }
#endif
    // The HID channels only on a link that is encrypted with a stored or just
    // made key (BTstack's default, but everything rests on it). hid_host_init
    // reads it, so it comes first.
    gap_set_security_level(LEVEL_2);
    // The shortest encryption key the Bluetooth standard lets a device ask
    // for. BTstack's default is the longest (16) since 1.8.3, which some older
    // devices in use can't do.
    gap_set_required_encryption_key_size(7);
    hid_host_init(hid_classic_descriptors, HID_CLASSIC_DESCRIPTOR_STORAGE);
    hid_host_register_packet_handler(&hid_classic_on_hid_event);
    hid_classic_offer_service_list();

    // Keyboards show a passkey for the user to type; mice and controllers
    // fall back to Just Works. Bond so the link key is stored.
    // Display and yes/no: a device that shows a number to compare asks the
    // window (pairing_prompt); everything else pairs as before, answered in
    // hid_classic_on_hci_event.
    gap_ssp_set_io_capability(SSP_IO_CAPABILITY_DISPLAY_YES_NO);
    gap_ssp_set_authentication_requirement(
        SSP_IO_AUTHREQ_MITM_PROTECTION_NOT_REQUIRED_GENERAL_BONDING);
    gap_ssp_set_auto_accept(0);

    // Over the Nodes page's "most devices at once", new links are refused.
    gap_register_classic_connection_filter(&hid_classic_accept_connection);

    // As in BTstack's hid_host_demo: be central, allow sniff for battery life.
    hci_set_master_slave_policy(HCI_ROLE_MASTER);
    gap_set_default_link_policy_settings(LM_LINK_POLICY_ENABLE_SNIFF_MODE |
                                         LM_LINK_POLICY_ENABLE_ROLE_SWITCH);

    // Page scan on, so bonded devices can reconnect to us.
    gap_connectable_control(1);

    hid_classic_hci_registration.callback = &hid_classic_on_hci_event;
    hci_add_event_handler(&hid_classic_hci_registration);
}

static uint8_t hid_classic_start_pairing(const uint8_t address[6], bool audio)
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    // Already connected: refused without touching the bond, which a refused `pair` must never cost.
    if (hid_classic_link_by_address(target) != NULL) {
        printf("[classic] %s is connected already; not paired again (disconnect it first)\n",
               bd_addr_to_str(target));
        return ERROR_CODE_COMMAND_DISALLOWED;
    }
#if BLUETEETH_PC && !BLUETEETH_USB_LINK
    memcpy(hid_classic_console_target, target, BD_ADDR_LEN);
    hid_classic_console_target_set = true;
#endif
    hid_classic_fallback_tried = false;
    uint16_t cid               = 0;
#if BLUETEETH_AUDIO
    uint8_t status = audio ? audio_connect(target)
                           : hid_host_connect(target, HID_CLASSIC_PROTOCOL, &cid);
#else
    if (audio) {
        return ERROR_CODE_UNSUPPORTED_FEATURE_OR_PARAMETER_VALUE;
    }
    uint8_t status = hid_host_connect(target, HID_CLASSIC_PROTOCOL, &cid);
#endif
    if (status != ERROR_CODE_SUCCESS) {
        printf("[classic] can't start connecting to %s (status 0x%02x)\n", bd_addr_to_str(target),
               status);
        return status;
    }
    // `pair` means a fresh pairing. A device put into pairing mode has
    // usually forgotten us (a Joy-Con does when its sync button is held),
    // so an old link key would only fail authentication, and the device then
    // refuses the HID channel (L2CAP 0x66). The key is dropped when this
    // link is up (HCI_EVENT_CONNECTION_COMPLETE), so an attempt that never
    // connects leaves the bond as it was.
    memcpy(hid_classic_fresh_address, target, BD_ADDR_LEN);
    hid_classic_fresh = true;
    printf("[classic] connecting to %s (id %u)...\n", bd_addr_to_str(target), (unsigned)cid);
    return ERROR_CODE_SUCCESS;
}

uint8_t hid_classic_pair(const uint8_t address[6])
{
    return hid_classic_start_pairing(address, false);
}

uint8_t hid_classic_pair_audio(const uint8_t address[6])
{
    return hid_classic_start_pairing(address, true);
}

#if BLUETEETH_AUDIO
void hid_classic_audio_up(const uint8_t address[6])
{
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL) {
        link->audio = true;
        hid_classic_descriptor_ready(link);
    }
}

void hid_classic_audio_down(const uint8_t address[6])
{
    tunnel_node_device_down(TUNNEL_TRANSPORT_CLASSIC, AUDIO_DEVICE_ID, 0);
    hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL) {
        link->audio            = false;
        link->descriptor_ready = false;
        link->announced        = false;
        btstack_run_loop_remove_timer(&link->name_timer);
    }
}

void hid_classic_audio_drop(const uint8_t address[6])
{
    const hid_classic_link_t *link = hid_classic_link_by_address(address);
    if (link != NULL) {
        gap_disconnect(link->handle);
    }
}
#endif

void hid_classic_cancel_pair(const uint8_t address[6])
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    if (hid_classic_fresh && memcmp(hid_classic_fresh_address, target, BD_ADDR_LEN) == 0) {
        hid_classic_fresh = false; // if it still connects, its old key stays
    }
    if (hid_classic_fallback_pending &&
        memcmp(hid_classic_fallback_address, target, BD_ADDR_LEN) == 0) {
        btstack_run_loop_remove_timer(&hid_classic_fallback_timer);
        hid_classic_fallback_pending = false;
    }
    // Still being called: BTstack has no call to stop that, but follows the
    // command's end. If it can't be sent now, the attempt runs out by itself.
    const hci_connection_t *link = hci_connection_for_bd_addr_and_type(target, BD_ADDR_TYPE_ACL);
    if (link != NULL && link->state == SENT_CREATE_CONNECTION &&
        hci_can_send_command_packet_now()) {
        hci_send_cmd(&hci_create_connection_cancel, target);
    }
}

void hid_classic_unknown_answer(const uint8_t address[6], bool allow)
{
    bd_addr_t target;
    memcpy(target, address, BD_ADDR_LEN);
    hid_classic_link_t *link = hid_classic_link_by_address(target);
    if (link == NULL || !link->unknown || link->allowed) {
        return;
    }
    uint8_t  held  = link->held;
    uint32_t value = link->held_value;
    link->held     = HID_CLASSIC_HELD_NONE;
    btstack_run_loop_remove_timer(&link->unknown_timer);
    if (!allow) {
        // Say no to what it asked, and drop it.
        hid_classic_refuse(target, held);
        gap_disconnect(link->handle);
        return;
    }
    // Allowed: answer it as for any device (pairing.c runs a session for it,
    // so prompts go to the window).
    link->allowed = true;
    switch (held) {
    case HID_CLASSIC_HELD_PIN:
        if (!link->name_done) {
            link->pin_pending = true;
        } else {
            hid_classic_answer_pin(target, link->name);
        }
        break;
    case HID_CLASSIC_HELD_CONFIRM:
        if (!hid_classic_is_comparison(target) ||
            !pairing_prompt(target, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_CONFIRM, value)) {
            gap_ssp_confirmation_response(target);
        }
        break;
    case HID_CLASSIC_HELD_PASSKEY:
        if (!pairing_prompt(target, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_ENTER_PASSKEY, 0)) {
            gap_ssp_passkey_negative(target);
        }
        break;
    case HID_CLASSIC_HELD_SHOWN:
        pairing_prompt(target, HCI_CON_HANDLE_INVALID, TUNNEL_PROMPT_SHOW_PASSKEY, value);
        break;
    default:
        break; // nothing asked yet: it pairs when it asks
    }
}

void hid_classic_signal_ok(hci_con_handle_t handle)
{
    hid_classic_link_t *link = hid_classic_link_by_handle(handle);
    if (link != NULL && !link->signal_ok) {
        link->signal_ok = true;
        hid_classic_maybe_announce(link);
    }
}

int hid_classic_connected_count(void)
{
    return hid_classic_open;
}

int hid_classic_link_count(void)
{
    int count = 0;
    for (int i = 0; i < HID_CLASSIC_MAX_LINKS; i++) {
        count += hid_classic_links[i].used ? 1 : 0;
    }
    return count;
}

bool hid_classic_send_report(uint16_t cid, uint8_t report_type, int report_id,
                             const uint8_t *report, uint8_t length)
{
    uint16_t id = report_id < 0 ? HID_REPORT_ID_UNDEFINED : (uint16_t)report_id;
    uint8_t  status;
    if (report_type == HID_REPORT_TYPE_OUTPUT) {
        status = hid_host_send_report(cid, id, report, length); // interrupt channel
    } else {
        status = hid_host_send_set_report(cid, (hid_report_type_t)report_type, id, report, length);
    }
    return status == ERROR_CODE_SUCCESS;
}

uint8_t hid_classic_get_report(uint16_t cid, uint8_t report_type, int report_id)
{
    uint16_t id     = report_id < 0 ? HID_REPORT_ID_UNDEFINED : (uint16_t)report_id;
    uint8_t  status = hid_host_send_get_report(cid, (hid_report_type_t)report_type, id);
    switch (status) {
    case ERROR_CODE_SUCCESS:
        return TUNNEL_REPLY_OK;
    case ERROR_CODE_COMMAND_DISALLOWED:
        return TUNNEL_REPLY_BUSY; // a SET_REPORT, or a stuck GET_REPORT, still running
    default:
        return TUNNEL_REPLY_SEND_FAILED;
    }
}
