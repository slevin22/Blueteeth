/*
 * Tests for the node's Bluetooth modules together (pairing, hid_le,
 * hid_classic, room, bonds, discovery): pairing a device afresh, whatever it
 * was to the node before, and links that go wrong. BTstack is a stand-in
 * (fake_btstack.h); the test is the service, the radio and the devices.
 */

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "bonds.h"
#include "discovery.h"
#include "fake_btstack.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "identity.h"
#include "node_settings.h"
#include "pairing.h"
#include "radio.h"
#include "report_log.h"
#include "room.h"
#include "switch2.h"
#include "switch2_wake.h"
#include "test_harness.h"
#include "tv_node.h"
#include "tunnel_node.h"

// =============================================================================
// Stand-ins: the rest of the node
// =============================================================================

enum { SENT_MAX = 64 };

typedef struct {
    uint8_t type;
    uint8_t payload[64];
    size_t  length;
} sent_t;

static sent_t  test_sent[SENT_MAX]; // to the service, oldest first
static int     test_sent_count;
static int     test_devices_up;
static uint8_t test_last_up[6];

void tunnel_node_send_message(uint8_t type, const uint8_t *payload, size_t length)
{
    if (test_sent_count < SENT_MAX) {
        sent_t *sent = &test_sent[test_sent_count++];
        sent->type   = type;
        sent->length = length < sizeof sent->payload ? length : sizeof sent->payload;
        memcpy(sent->payload, payload, sent->length);
    }
}

static uint16_t          test_last_id;
static tunnel_node_ids_t test_last_ids;

void tunnel_node_device_up(uint8_t transport, uint16_t id, uint8_t address_type,
                           const uint8_t address[TUNNEL_ADDRESS_LEN], const tunnel_node_ids_t *ids,
                           const char *name, const uint8_t *descriptor, uint16_t descriptor_length)
{
    (void)transport, (void)address_type, (void)name, (void)descriptor;
    test_last_id = id;
    memset(&test_last_ids, 0, sizeof test_last_ids);
    if (ids != NULL) {
        test_last_ids = *ids;
    }
    (void)descriptor_length;
    test_devices_up++;
    memcpy(test_last_up, address, 6);
    pairing_device_up(address);
}

static char test_last_log[128];

void tunnel_node_log(uint8_t level, const char *text)
{
    (void)level;
    snprintf(test_last_log, sizeof test_last_log, "%s", text);
}

// clang-format off
void tunnel_node_device_down(uint8_t t, uint16_t i, uint8_t r) { (void)t, (void)i, (void)r; }
void tunnel_node_device_report(uint8_t t, uint16_t i, const uint8_t *r, uint16_t n) { (void)t, (void)i, (void)r, (void)n; }
void tunnel_node_device_got_report(uint8_t t, uint16_t i, uint8_t s, const uint8_t *r, uint16_t n) { (void)t, (void)i, (void)s, (void)r, (void)n; }
bool tunnel_node_service_present(void) { return true; }
void report_log_report(const char *t, uint16_t i, const uint8_t *r, uint16_t n) { (void)t, (void)i, (void)r, (void)n; }
void report_log_forget(const char *t, uint16_t i) { (void)t, (void)i; }
void report_log_private(const char *format, ...) { (void)format; }
bool radio_running(void) { return true; }
bool identity_import(const bond_identity_t *identity) { (void)identity; return true; }
// clang-format on

// =============================================================================
// Helpers
// =============================================================================

// Core 5.3, Vol 3, Part H, D.7: this key made this private address.
static const uint8_t IRK[16]    = {0xec, 0x02, 0x34, 0xa3, 0x57, 0xc8, 0xad, 0x05,
                                   0x34, 0x10, 0x10, 0xa6, 0x0a, 0x39, 0x7d, 0x9b};
static const uint8_t PRIVATE[6] = {0x70, 0x81, 0x94, 0x0d, 0xfb, 0xaa};

static const uint8_t PAD[6]      = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0x10}; // LE, public
static const uint8_t OTHER[6]    = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0x11};
static const uint8_t KEYBOARD[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0x20}; // Classic

static bond_record_t le_bond(const uint8_t address[6], uint8_t fill)
{
    bond_record_t record;
    memset(&record, 0, sizeof record);
    record.kind           = BOND_RECORD_LE;
    record.as.le.key_size = 16;
    memcpy(record.as.le.address, address, 6);
    memcpy(record.as.le.irk, IRK, sizeof IRK);
    memset(record.as.le.ltk, fill, sizeof record.as.le.ltk);
    if (memcmp(address, PAD, 6) != 0) {
        record.as.le.irk[0] = address[5]; // another device's
    }
    return record;
}

static bond_record_t classic_bond(const uint8_t address[6], uint8_t fill)
{
    bond_record_t record;
    memset(&record, 0, sizeof record);
    record.kind                = BOND_RECORD_CLASSIC;
    record.as.classic.key_type = 4;
    memcpy(record.as.classic.address, address, 6);
    memset(record.as.classic.link_key, fill, sizeof record.as.classic.link_key);
    return record;
}

// Over half of what a 32-bit count of ms can tell apart (24.8 days), a day at
// a time: fake_pass() can't tell more apart either.
static void weeks_pass(void)
{
    for (int day = 0; day < 26; day++) {
        fake_pass(24u * 3600 * 1000);
    }
}

static uint8_t from_service(uint8_t type, const uint8_t *payload, size_t length)
{
    tunnel_frame_t frame = {.type = type, .length = (uint16_t)length, .payload = payload};
    return type == TUNNEL_TYPE_ARBITRATION || type == TUNNEL_TYPE_CONNECT
               ? room_on_frame(&frame)
               : pairing_on_frame(&frame);
}

static void pair(uint8_t transport, uint8_t address_type, const uint8_t address[6])
{
    uint8_t payload[8] = {transport, address_type};
    memcpy(&payload[2], address, 6);
    CHECK(from_service(TUNNEL_TYPE_PAIR, payload, sizeof payload) == 0);
}

static void connect_device(const uint8_t address[6])
{
    uint8_t payload[7] = {0};
    memcpy(&payload[1], address, 6);
    CHECK(from_service(TUNNEL_TYPE_CONNECT, payload, sizeof payload) == 0);
}

static void service_decides(void)
{
    uint8_t mode = TUNNEL_ARBITRATION_SERVICE;
    CHECK(from_service(TUNNEL_TYPE_ARBITRATION, &mode, 1) == 0);
}

static uint8_t last_status(uint8_t type)
{
    for (int i = test_sent_count - 1; i >= 0; i--) {
        if (test_sent[i].type == type) {
            return test_sent[i].payload[test_sent[i].length - 1];
        }
    }
    return 0xFF;
}

static int sent_count(uint8_t type)
{
    int count = 0;
    for (int i = 0; i < test_sent_count; i++) {
        count += test_sent[i].type == type;
    }
    return count;
}

static uint8_t push(const bond_record_t *record)
{
    uint8_t payload[64];
    size_t  length = tunnel_bond_record_encode(record, payload, sizeof payload);
    CHECK(from_service(TUNNEL_TYPE_BOND_PUSH, payload, length) == 0);
    return last_status(TUNNEL_TYPE_BOND_PUSHED);
}

// The Security Manager has stored a bond for the link.
static void bond_link(hci_con_handle_t handle, const bond_record_t *record)
{
    CHECK(bonds_store(record) == BONDS_STORED);
    fake_sm_set_index(handle, bonds_le_lookup(record->as.le.address_type, record->as.le.address));
}

static void setup(void)
{
    static bool started;
    if (!started) {
        started = true;
        fake_reset();
        hid_classic_init();
        hid_le_init();
        switch2_wake_init();
        discovery_init();
#if BLUETEETH_TV
        tv_node_init();
#endif
    }
    room_on_sync();
    fake_reset();
    node_settings_set_max_devices(8);
    node_settings_set_unknown_devices(TUNNEL_UNKNOWN_DEVICES_REFUSE);
    node_settings_set_room(TUNNEL_SETTING_WEAK_BELOW, 0); // no signal check
    test_sent_count = 0;
    test_devices_up = 0;
}

static void teardown(void)
{
    CHECK(!fake_timer_added_twice());
}

// An LE device connected and announced here under `record`.
static hci_con_handle_t le_device_in_use(const bond_record_t *record)
{
    CHECK(bonds_store(record) == BONDS_STORED);
    fake_le_advertises(record->as.le.address_type, record->as.le.address);
    hci_con_handle_t handle = fake_le_connects();
    fake_sm_set_index(handle, bonds_le_lookup(record->as.le.address_type, record->as.le.address));
    fake_sm_reencrypted(handle, ERROR_CODE_SUCCESS);
    fake_hids_connected(handle, ERROR_CODE_SUCCESS);
    return handle;
}

static bool connecting_to(const uint8_t address[6])
{
    bd_addr_t now;
    return fake_le_connecting(now) && memcmp(now, address, 6) == 0;
}

static bool calling(const uint8_t address[6])
{
    bd_addr_t now;
    return fake_classic_connecting(now) && memcmp(now, address, 6) == 0;
}

// =============================================================================
// Tests: LE pairing
// =============================================================================

static void private_addresses_resolve_with_their_key_only(void)
{
    uint8_t other[16];
    memcpy(other, IRK, sizeof other);
    other[15] ^= 1;
    CHECK(bonds_le_resolves(IRK, BD_ADDR_TYPE_LE_RANDOM, PRIVATE));
    CHECK(!bonds_le_resolves(other, BD_ADDR_TYPE_LE_RANDOM, PRIVATE));
    CHECK(!bonds_le_resolves(IRK, BD_ADDR_TYPE_LE_PUBLIC, PRIVATE));
}

static void le_pairing_forgets_the_old_bond_before_securing_the_link(void)
{
    setup();
    bond_record_t old = le_bond(PAD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(bonds_has(&old)); // until the link is up
    fake_le_connects();
    CHECK(bonds_le_count() == 0);
    CHECK(fake_sm_requests() == 1);
    teardown();
}

static void le_pairing_by_a_private_address_forgets_the_old_bond_too(void)
{
    setup();
    bond_record_t old = le_bond(PAD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_RANDOM, PRIVATE);
    hci_con_handle_t handle = fake_le_connects();
    CHECK(bonds_le_count() == 0);

    // The new bond is under the identity, as is the record the service gets.
    bond_record_t made = le_bond(PAD, 0x22);
    bond_link(handle, &made);
    fake_sm_paired(handle, ERROR_CODE_SUCCESS);
    fake_hids_connected(handle, ERROR_CODE_SUCCESS);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_OK);
    const sent_t *last = &test_sent[test_sent_count - 1];
    bond_record_t told;
    CHECK(last->type == TUNNEL_TYPE_BOND_RECORD);
    CHECK(tunnel_bond_record_decode(last->payload, last->length, &told) && bonds_has(&told));
    CHECK(memcmp(told.as.le.address, PAD, 6) == 0 && told.as.le.ltk[0] == 0x22);
    teardown();
}

static void le_pairing_takes_its_own_place_in_a_full_table(void)
{
    setup();
    for (uint8_t i = 0; i < le_device_db_max_count(); i++) {
        uint8_t address[6];
        memcpy(address, PAD, 6);
        address[5]           = (uint8_t)(PAD[5] + i);
        bond_record_t record = le_bond(address, i);
        CHECK(push(&record) == TUNNEL_BOND_PUSH_STORED);
    }
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_RANDOM, PRIVATE);
    CHECK(sent_count(TUNNEL_TYPE_PAIR_RESULT) == 0);
    CHECK(connecting_to(PRIVATE));
    fake_le_connects();
    CHECK(bonds_le_count() == le_device_db_max_count() - 1);
    teardown();
}

static void le_pairing_lets_go_of_a_connected_device_first(void)
{
    setup();
    node_settings_set_max_devices(1); // its own link is the one there is room for
    bond_record_t    old    = le_bond(PAD, 0x11);
    hci_con_handle_t handle = le_device_in_use(&old);
    CHECK(test_devices_up == 1);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_RANDOM, PRIVATE);
    CHECK(sent_count(TUNNEL_TYPE_PAIR_RESULT) == 0);
    CHECK(fake_is_dropping(handle));
    fake_pass(200);
    CHECK(!connecting_to(PRIVATE));
    fake_disconnects(handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD); // back for its old bond
    CHECK(!connecting_to(PAD));
    fake_pass(50);
    CHECK(connecting_to(PRIVATE));
    CHECK(bonds_has(&old));
    fake_le_connects();
    CHECK(bonds_le_count() == 0);
    teardown();
}

static void pairing_ends_if_the_old_link_doesnt_go(void)
{
    setup();
    bond_record_t old = le_bond(PAD, 0x11);
    le_device_in_use(&old);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, PAD);
    fake_pass(3100);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_BUSY);
    CHECK(bonds_has(&old));
    teardown();
}

static void an_old_bond_pushed_while_pairing_isnt_stored(void)
{
    setup();
    bond_record_t old   = le_bond(PAD, 0x11);
    bond_record_t other = le_bond(OTHER, 0x33);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_RANDOM, PRIVATE);
    hci_con_handle_t handle = fake_le_connects();
    CHECK(push(&old) == TUNNEL_BOND_PUSH_PAIRING);
    CHECK(push(&other) == TUNNEL_BOND_PUSH_STORED);
    bond_record_t made = le_bond(PAD, 0x22);
    bond_link(handle, &made);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_PAIRING);
    fake_sm_paired(handle, ERROR_CODE_SUCCESS);
    fake_hids_connected(handle, ERROR_CODE_SUCCESS);
    // On its way before the service had the new one.
    CHECK(push(&old) == TUNNEL_BOND_PUSH_PAIRING);
    CHECK(push(&made) == TUNNEL_BOND_PUSH_STORED);
    CHECK(bonds_has(&made));
    fake_pass(5000);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    teardown();
}

static void the_old_bond_is_stored_again_after_a_failed_pairing(void)
{
    setup();
    bond_record_t old = le_bond(PAD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, PAD);
    hci_con_handle_t handle = fake_le_connects();
    fake_sm_paired(handle, ERROR_CODE_AUTHENTICATION_FAILURE);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_REFUSED);
    CHECK(fake_is_dropping(handle));
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    CHECK(bonds_has(&old));
    teardown();
}

// =============================================================================
// Tests: LE links
// =============================================================================

static void the_next_connect_waits_for_a_cancelled_ones_end(void)
{
    setup();
    bond_record_t pad   = le_bond(PAD, 0x11);
    bond_record_t other = le_bond(OTHER, 0x22);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED && push(&other) == TUNNEL_BOND_PUSH_STORED);
    service_decides();
    connect_device(PAD);
    CHECK(connecting_to(PAD));
    fake_pass(3000);
    connect_device(OTHER);
    fake_pass(2300); // the first one's 5 s are over
    CHECK(fake_le_was_cancelled());
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 1);
    CHECK(!connecting_to(OTHER));
    fake_le_cancel_ends();
    fake_pass(300);
    CHECK(connecting_to(OTHER));
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 1);
    fake_le_connects();

    connect_device(PAD); // BTstack takes it again
    CHECK(connecting_to(PAD));
    teardown();
}

static void a_cancel_without_an_end_doesnt_block_connecting(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, OTHER);
    fake_pass(10000);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_NOT_FOUND);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(!connecting_to(PAD));
    fake_pass(1000);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(connecting_to(PAD));
    teardown();
}

static void a_device_that_refuses_its_keys_is_dropped_and_left_alone(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    hci_con_handle_t handle = fake_le_connects();
    fake_sm_set_index(handle, bonds_le_lookup(0, PAD));
    fake_sm_reencrypted(handle, ERROR_CODE_PIN_OR_KEY_MISSING);
    fake_sm_paired(handle, ERROR_CODE_PIN_OR_KEY_MISSING); // BTstack says both
    CHECK(fake_is_dropping(handle));
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 0); // the service didn't choose
    CHECK(bonds_has(&pad));
    fake_disconnects(handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(!connecting_to(PAD));
    fake_pass(node_settings_room()->refuse_s * 1000u);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(connecting_to(PAD));
    teardown();
}

static void the_service_hears_when_a_chosen_device_cant_be_used(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    service_decides();
    connect_device(PAD);
    hci_con_handle_t handle = fake_le_connects();
    fake_sm_set_index(handle, bonds_le_lookup(0, PAD));
    fake_sm_reencrypted(handle, ERROR_CODE_SUCCESS);
    fake_hids_connected(handle, ERROR_CODE_UNSUPPORTED_FEATURE_OR_PARAMETER_VALUE);
    CHECK(fake_is_dropping(handle));
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 1);
    CHECK(last_status(TUNNEL_TYPE_CONNECT_FAILED) == TUNNEL_CONNECT_TIMED_OUT);
    CHECK(test_devices_up == 0);
    teardown();
}

static void a_link_that_goes_by_itself_isnt_held_against_the_device(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    hci_con_handle_t handle                  = fake_le_connects();
    hci_connection_for_handle(handle)->state = RECEIVED_DISCONNECTION_COMPLETE;
    fake_sm_reencrypted(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(connecting_to(PAD));
    teardown();
}

static void a_device_refused_once_isnt_refused_again_weeks_later(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, PAD);
    hci_con_handle_t handle = fake_le_connects();
    fake_sm_set_index(handle, bonds_le_lookup(0, PAD));
    fake_sm_reencrypted(handle, ERROR_CODE_PIN_OR_KEY_MISSING);
    fake_disconnects(handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
    CHECK(room_refusing(TUNNEL_TRANSPORT_LE, PAD));
    weeks_pass();
    CHECK(!room_refusing(TUNNEL_TRANSPORT_LE, PAD));
    teardown();
}

static void pairing_a_device_ends_the_services_connect_to_it(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED);
    service_decides();
    connect_device(PAD);
    CHECK(connecting_to(PAD));
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, PAD);
    CHECK(last_status(TUNNEL_TYPE_CONNECT_FAILED) == TUNNEL_CONNECT_PAIRING);
    CHECK(fake_le_was_cancelled());
    fake_le_cancel_ends();
    fake_pass(300);
    CHECK(connecting_to(PAD)); // to pair
    fake_pass(5000);           // the CONNECT's 5 s are over
    CHECK(connecting_to(PAD) && !fake_le_was_cancelled());
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 1);
    CHECK(sent_count(TUNNEL_TYPE_PAIR_RESULT) == 0);
    teardown();
}

static void a_waiting_connect_doesnt_start_while_pairing(void)
{
    setup();
    bond_record_t pad   = le_bond(PAD, 0x11);
    bond_record_t other = le_bond(OTHER, 0x22);
    CHECK(push(&pad) == TUNNEL_BOND_PUSH_STORED && push(&other) == TUNNEL_BOND_PUSH_STORED);
    service_decides();
    connect_device(PAD);
    connect_device(OTHER); // waits for the first
    pair(TUNNEL_TRANSPORT_LE, BD_ADDR_TYPE_LE_PUBLIC, PAD);
    fake_le_cancel_ends();
    CHECK(!connecting_to(OTHER));
    fake_pass(300);
    CHECK(connecting_to(PAD)); // to pair
    fake_pass(5000);
    CHECK(connecting_to(PAD));
    CHECK(sent_count(TUNNEL_TYPE_CONNECT_FAILED) == 2); // the other's time is up
    teardown();
}

// =============================================================================
// Tests: Classic
// =============================================================================

static void a_paired_address_that_pairs_anew_is_refused(void)
{
    setup();
    bond_record_t real = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&real) == TUNNEL_BOND_PUSH_STORED);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    CHECK(handle != HCI_CON_HANDLE_INVALID);
    fake_classic_asks_to_pair(KEYBOARD);
    CHECK(fake_classic_accepted() == 0 && fake_classic_refused() == 1);
    CHECK(fake_is_dropping(handle));
    CHECK(bonds_has(&real));
    teardown();
}

static void a_paired_address_that_pairs_anew_is_asked_about(void)
{
    setup();
    node_settings_set_unknown_devices(TUNNEL_UNKNOWN_DEVICES_ASK);
    bond_record_t real = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&real) == TUNNEL_BOND_PUSH_STORED);
    fake_classic_comes_in(KEYBOARD);
    fake_classic_asks_to_pair(KEYBOARD);
    CHECK(sent_count(TUNNEL_TYPE_UNKNOWN_DEVICE) == 1);
    CHECK(fake_classic_accepted() == 0 && fake_classic_refused() == 0);
    uint8_t answer[7];
    memcpy(answer, KEYBOARD, 6);
    answer[6] = TUNNEL_UNKNOWN_ALLOW;
    CHECK(from_service(TUNNEL_TYPE_UNKNOWN_ANSWER, answer, sizeof answer) == 0);
    CHECK(fake_classic_accepted() == 1);
    teardown();
}

static void a_paired_device_that_lost_its_key_pairs_from_the_window(void)
{
    setup();
    bond_record_t old = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    CHECK(calling(KEYBOARD));
    CHECK(bonds_has(&old));
    hci_con_handle_t handle = fake_classic_connects();
    CHECK(bonds_count() == 0); // so the radio has no key to offer
    fake_classic_asks_to_pair(KEYBOARD);
    CHECK(fake_classic_accepted() == 1);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_PAIRING);
    bond_record_t made = classic_bond(KEYBOARD, 0x22);
    CHECK(bonds_store(&made) == BONDS_STORED); // as BTstack does with the new key
    fake_name_arrives(KEYBOARD, "Keyboard");
    fake_hid_opens(handle, 7);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_OK);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_PAIRING);
    CHECK(bonds_has(&made));
    weeks_pass(); // over long ago, and still
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    teardown();
}

static void a_device_refused_by_the_owner_is_asked_about_weeks_later(void)
{
    setup();
    node_settings_set_unknown_devices(TUNNEL_UNKNOWN_DEVICES_ASK);
    CHECK(pairing_unknown_may_ask(OTHER));
    tunnel_unknown_device_t device = {.transport = TUNNEL_TRANSPORT_LE};
    memcpy(device.address, OTHER, 6);
    CHECK(pairing_unknown_ask(&device));
    uint8_t answer[7];
    memcpy(answer, OTHER, 6);
    answer[6] = TUNNEL_UNKNOWN_REFUSE;
    CHECK(from_service(TUNNEL_TYPE_UNKNOWN_ANSWER, answer, sizeof answer) == 0);
    CHECK(!pairing_unknown_may_ask(OTHER));
    fake_pass(59000);
    CHECK(!pairing_unknown_may_ask(OTHER));
    weeks_pass();
    CHECK(pairing_unknown_may_ask(OTHER));
    teardown();
}

static void classic_pairing_lets_go_of_a_connected_device_first(void)
{
    setup();
    bond_record_t old = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    CHECK(fake_is_dropping(handle));
    fake_disconnects(handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
    CHECK(!fake_classic_requests(KEYBOARD)); // not back in on its old key
    fake_pass(50);
    CHECK(calling(KEYBOARD));
    fake_classic_connects();
    CHECK(bonds_count() == 0);
    teardown();
}

static void classic_pairing_waits_for_the_scan_to_end(void)
{
    setup();
    uint8_t seconds = 20;
    CHECK(from_service(TUNNEL_TYPE_SCAN_START, &seconds, 1) == 0);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    CHECK(!fake_inquiring() && discovery_ending());
    fake_pass(200);
    CHECK(!calling(KEYBOARD)); // the radio would refuse
    fake_inquiry_ends();
    fake_pass(50);
    CHECK(calling(KEYBOARD));
    teardown();
}

static void a_scan_that_never_says_it_ended_doesnt_block_pairing(void)
{
    setup();
    uint8_t seconds = 20;
    CHECK(from_service(TUNNEL_TYPE_SCAN_START, &seconds, 1) == 0);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    fake_pass(3100);
    CHECK(calling(KEYBOARD));
    fake_inquiry_ends();
    teardown();
}

// Cancelled and asked for again at once: the first attempt's end comes in
// while the second waits for its link to go.
static void an_earlier_attempts_failure_doesnt_end_the_next(void)
{
    setup();
    bond_record_t old = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    pairing_failed(KEYBOARD, L2CAP_CONNECTION_BASEBAND_DISCONNECT);
    CHECK(pairing_busy());
    fake_disconnects(handle, ERROR_CODE_CONNECTION_TERMINATED_BY_LOCAL_HOST);
    fake_pass(50);
    CHECK(calling(KEYBOARD));
    pairing_failed(KEYBOARD, ERROR_CODE_PAGE_TIMEOUT); // its own
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_NOT_FOUND);
    teardown();
}

static void cancelling_a_classic_pairing_keeps_the_old_bond(void)
{
    setup();
    bond_record_t old = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&old) == TUNNEL_BOND_PUSH_STORED);
    pair(TUNNEL_TRANSPORT_CLASSIC, 0, KEYBOARD);
    uint8_t reject[11];
    memset(reject, 0, sizeof reject);
    memcpy(reject, KEYBOARD, 6);
    reject[6] = TUNNEL_INPUT_REJECT;
    CHECK(from_service(TUNNEL_TYPE_PAIR_INPUT, reject, sizeof reject) == 0);
    CHECK(last_status(TUNNEL_TYPE_PAIR_RESULT) == TUNNEL_PAIR_CANCELLED);
    CHECK(fake_classic_cancelled());
    fake_classic_comes_in(KEYBOARD); // it connects after all, on its own
    CHECK(bonds_has(&old));
    teardown();
}

static void a_device_that_opens_hid_again_is_announced_again(void)
{
    setup();
    bond_record_t bond = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&bond) == TUNNEL_BOND_PUSH_STORED);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    fake_hid_opens(handle, 7); // no name yet: a timer waits for it
    fake_hid_closes(7);
    fake_hid_opens(handle, 8);
    fake_name_arrives(KEYBOARD, "Keyboard");
    CHECK(test_devices_up == 1);
    fake_hid_closes(8);
    fake_hid_opens(handle, 9);
    CHECK(test_devices_up == 2);
    teardown();
}

// Otherwise it only seems not to wake up.
static void a_device_that_calls_and_cant_be_used_is_logged(void)
{
    setup();
    bond_record_t bond = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&bond) == TUNNEL_BOND_PUSH_STORED);
    test_last_log[0] = '\0';
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    CHECK(strstr(test_last_log, "ended before it was encrypted (0x13)") != NULL);
    // Also while its signal is still being checked, as by default.
    node_settings_set_room(TUNNEL_SETTING_WEAK_BELOW, (uint8_t)-85);
    test_last_log[0] = '\0';
    handle           = fake_classic_comes_in(KEYBOARD);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    CHECK(strstr(test_last_log, "ended before it was encrypted (0x13)") != NULL);
    node_settings_set_room(TUNNEL_SETTING_WEAK_BELOW, 0);
    // One that was used just ends.
    test_last_log[0] = '\0';
    handle           = fake_classic_comes_in(KEYBOARD);
    fake_name_arrives(KEYBOARD, "Keyboard");
    fake_hid_opens(handle, 7);
    CHECK(test_devices_up == 1);
    fake_hid_closes(7);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    CHECK(strstr(test_last_log, "called, but") == NULL);
    teardown();
}

static void a_device_whose_call_failed_is_answered_the_other_way(void)
{
    setup();
    bond_record_t bond = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&bond) == TUNNEL_BOND_PUSH_STORED);
    fake_pass(120000); // calls of the tests before are forgotten
    int asked = fake_classic_encryption_asked();
    test_last_log[0] = '\0';
    CHECK(fake_classic_requests(KEYBOARD)); // accepted, and then nothing
    CHECK(fake_classic_role() == HCI_ROLE_MASTER);
    fake_pass(10000);
    CHECK(strstr(test_last_log, "never finished connecting") != NULL);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    CHECK(fake_classic_role() == HCI_ROLE_SLAVE);
    CHECK(fake_classic_encryption_asked() == asked + 1);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    handle = fake_classic_comes_in(KEYBOARD); // that failed too: they take turns
    CHECK(fake_classic_role() == HCI_ROLE_MASTER);
    CHECK(fake_classic_encryption_asked() == asked + 1);
    fake_name_arrives(KEYBOARD, "Keyboard");
    fake_hid_opens(handle, 7);
    CHECK(test_devices_up == 1);
    test_last_log[0] = '\0';
    fake_pass(10000);
    CHECK(strstr(test_last_log, "called, but") == NULL);
    fake_hid_closes(7);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    CHECK(fake_classic_requests(KEYBOARD)); // it worked: the usual way again
    CHECK(fake_classic_role() == HCI_ROLE_MASTER);
    teardown();
}

// Without its IDs a DualSense is a gamepad like any other: wrong buttons.
static void a_classic_device_is_announced_with_its_ids(void)
{
    setup();
    static const fake_device_id_t DUALSENSE = {
        .source = TUNNEL_ID_SOURCE_USB, .vendor = 0x054C, .product = 0x0CE6, .version = 0x0100};
    fake_classic_device_id(&DUALSENSE);
    bond_record_t bond = classic_bond(KEYBOARD, 0x11);
    CHECK(push(&bond) == TUNNEL_BOND_PUSH_STORED);
    hci_con_handle_t handle = fake_classic_comes_in(KEYBOARD);
    fake_name_arrives(KEYBOARD, "DualSense Wireless Controller");
    fake_hid_opens(handle, 7);
    CHECK(test_devices_up == 1);
    CHECK(test_last_ids.source == TUNNEL_ID_SOURCE_USB);
    CHECK(test_last_ids.vendor_id == 0x054C && test_last_ids.product_id == 0x0CE6);
    CHECK(test_last_ids.version == 0x0100);
    // One that gives none is in the log.
    static const fake_device_id_t NONE = {.source = 0};
    fake_classic_device_id(&NONE);
    fake_hid_closes(7);
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    handle = fake_classic_comes_in(KEYBOARD);
    fake_name_arrives(KEYBOARD, "Keyboard");
    test_last_log[0] = '\0';
    fake_hid_opens(handle, 8);
    CHECK(test_devices_up == 2);
    CHECK(strstr(test_last_log, "no vendor and product ID (status 0x00") != NULL);
    teardown();
}

// =============================================================================
// Tests: discovery
// =============================================================================

static void a_scan_started_again_looks_for_classic_devices_too(void)
{
    setup();
    uint8_t seconds = 20;
    CHECK(from_service(TUNNEL_TYPE_SCAN_START, &seconds, 1) == 0);
    CHECK(fake_inquiring());
    CHECK(from_service(TUNNEL_TYPE_SCAN_START, &seconds, 1) == 0);
    CHECK(!fake_inquiring()); // the radio is still stopping the first
    fake_pass(100);
    fake_inquiry_ends();
    fake_pass(50);
    CHECK(fake_inquiring());
    fake_pass(20000);
    CHECK(!fake_inquiring() && !discovery_active());
    CHECK(last_status(TUNNEL_TYPE_SCAN_DONE) == TUNNEL_SCAN_DONE_TIME_UP);
    fake_inquiry_ends();
    fake_pass(1000);
    CHECK(!fake_inquiring()); // nothing is left to try
    teardown();
}

// A Joy-Con 2 (R) advertises no name, only Nintendo's data.
static void a_scan_names_a_switch2_controller(void)
{
    static const uint8_t ad[] = {0x02, 0x01, 0x06, 0x13, 0xFF, 0x53, 0x05, 0x01, 0x00, 0x03, 0x7E, 0x05,
                                 0x66, 0x20, 0x00, 0x01, 0x00, 0,    0,    0,    0,    0,    0};
    static const char    name[] = "Joy-Con 2 (R)";
    setup();
    uint8_t seconds = 20;
    CHECK(from_service(TUNNEL_TYPE_SCAN_START, &seconds, 1) == 0);
    fake_le_advertises_data(PAD, ad, sizeof ad);
    const sent_t *result = NULL;
    for (int i = 0; i < test_sent_count; i++) {
        result = test_sent[i].type == TUNNEL_TYPE_SCAN_RESULT ? &test_sent[i] : result;
    }
    size_t length = sizeof name - 1;
    CHECK(result != NULL && result->length > length &&
          memcmp(&result->payload[result->length - length], name, length) == 0);
    teardown();
}

static void a_switch2_controller_is_forgotten_with_all_the_others(void)
{
    static const uint8_t ad[] = {0x02, 0x01, 0x06, 0x13, 0xFF, 0x53, 0x05, 0x01, 0x00, 0x03, 0x7E, 0x05,
                                 0x66, 0x20, 0x00, 0x01, 0x00, 0,    0,    0,    0,    0,    0};
    setup();
    fake_le_advertises_data(PAD, ad, sizeof ad);
    CHECK(!switch2_is_ours(PAD) && switch2_claim(PAD));
    CHECK(switch2_is_ours(PAD));
    bonds_forget_all();
    CHECK(!switch2_is_ours(PAD));
    fake_le_advertises_data(PAD, ad, sizeof ad);
    CHECK(!connecting_to(PAD));
    teardown();
}

static void the_node_wakes_a_console_as_its_controller(void)
{
    // docs/research: a wake-up as captured, for a console at 98:E2:55:99:1F:97.
    static const uint8_t        ad[31] = {0x02, 0x01, 0x06, 0x1B, 0xFF, 0x53, 0x05, 0x01, 0x00, 0x03, 0x7E,
                                          0x05, 0x66, 0x20, 0x00, 0x01, 0x81, 0x97, 0x1F, 0x99, 0x55, 0xE2,
                                          0x98, 0x0F};
    const tunnel_switch2_wake_t wake   = {
          .address = {1, 2, 3, 4, 5, 6}, .product_id = 0x2066, .host = {0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97}};
    setup();
    fake_pass(2000);
    fake_le_advertises_data(wake.address, ad, sizeof ad);
    fake_le_advertises_data(wake.address, ad, sizeof ad); // told once a second
    CHECK(sent_count(TUNNEL_TYPE_SWITCH2_HEARD) == 1);
    const sent_t *heard = &test_sent[test_sent_count - 1];
    CHECK(heard->length == TUNNEL_SWITCH2_HEARD_LEN && memcmp(heard->payload, wake.address, 6) == 0);
    CHECK(heard->payload[6] == 0x66 && heard->payload[7] == 0x20);
    CHECK(memcmp(&heard->payload[8], wake.host, 6) == 0);
    bd_addr_t connecting;
    CHECK(!fake_le_connecting(connecting)); // it isn't this node's

    CHECK(fake_le_scans());
    switch2_wake(&wake);
    switch2_wake(&wake); // busy with the first
    CHECK(last_status(TUNNEL_TYPE_SWITCH2_WAKE_DONE) == TUNNEL_WAKE_BUSY);
    fake_pass(500);
    const fake_advertising_t *sends = fake_advertises();
    CHECK(sends->on && sends->length == sizeof ad && memcmp(sends->data, ad, sizeof ad) == 0);
    CHECK(memcmp(sends->address, wake.address, 6) == 0 && sends->address_type == BD_ADDR_TYPE_LE_RANDOM);
    CHECK(sends->type == 3 && sends->while_scanning == 1);
    CHECK(fake_le_scans()); // only stopped for a moment
    fake_pass(4000);
    CHECK(!sends->on);
    CHECK(sent_count(TUNNEL_TYPE_SWITCH2_WAKE_DONE) == 2);
    CHECK(last_status(TUNNEL_TYPE_SWITCH2_WAKE_DONE) == TUNNEL_WAKE_SENT);
    teardown();
}

#if BLUETEETH_TV
// =============================================================================
// Tests: a TV box (tv_node.h)
// =============================================================================

static const uint8_t BOX[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0x70};

static uint8_t tv_frame(uint8_t type, const void *payload, size_t length)
{
    tunnel_frame_t frame = {.type = type, .length = (uint16_t)length, .payload = payload};
    return tv_node_on_frame(&frame);
}

static uint8_t tv_state(void)
{
    for (int i = test_sent_count - 1; i >= 0; i--) {
        if (test_sent[i].type == TUNNEL_TYPE_TV_STATUS) {
            return test_sent[i].payload[0];
        }
    }
    return 0xFF;
}

static void tv_pair_from_the_window(void)
{
    static const uint8_t PAIR[] = {TUNNEL_TV_PAIR, 120, 0, 'D', 'e', 'n'};
    CHECK(tv_frame(TUNNEL_TYPE_TV_SET, PAIR, sizeof PAIR) == 0);
    fake_pass(1000);
}

static hci_con_handle_t tv_pair_box(void)
{
    tv_pair_from_the_window();
    CHECK(tv_state() == TUNNEL_TV_STATE_PAIRING && fake_advertises()->on);
    hci_con_handle_t handle = fake_box_connects(BOX);
    fake_sm_asks(SM_EVENT_PAIRING_STARTED, handle);
    CHECK(fake_names_random_address() && tv_node_busy());
    CHECK(hid_le_connect_device(0, PAD, false) == ERROR_CODE_COMMAND_DISALLOWED);
    fake_box_bonds(handle, BOX);
    fake_sm_paired(handle, ERROR_CODE_SUCCESS);
    CHECK(!fake_names_random_address() && !tv_node_busy());
    fake_pass(3000);
    CHECK(tv_state() == TUNNEL_TV_STATE_READY);
    return handle;
}

static void a_tv_box_pairs_beside_the_controllers(void)
{
    setup();
    bond_record_t    pad        = le_bond(PAD, 1);
    hci_con_handle_t controller = le_device_in_use(&pad);
    hci_con_handle_t box        = tv_pair_box();
    const fake_advertising_t *adv = fake_advertises();
    CHECK(adv->type == 0 && adv->address_type == BD_ADDR_TYPE_LE_RANDOM && (adv->address[0] & 0xC0) == 0xC0);
    const hci_connection_t *link = hci_connection_for_handle(box);
    CHECK(link->sm_connection.sm_own_addr_type == BD_ADDR_TYPE_LE_RANDOM);
    CHECK(memcmp(link->sm_connection.sm_own_address, adv->address, 6) == 0);
    CHECK(hid_le_connected_count() == 1 && hci_connection_for_handle(controller) != NULL);

    // Its bond is nobody else's business.
    bond_record_t record;
    CHECK(bonds_count() == 1 && !bonds_le_is_bonded(0, BOX) && bonds_le_lookup(0, PAD) >= 0);
    int found = 0;
    for (int i = 0; i < 16; i++) {
        found += bonds_le_record(i, &record);
    }
    CHECK(found == 1);
    fake_le_advertises(0, BOX);
    CHECK(!connecting_to(BOX));
    teardown();
}

static void keys_reach_the_box_and_never_stick(void)
{
    static const uint8_t UP[9]   = {1, 0, 0, 0x52};
    static const uint8_t LONG[4] = {1, 2, 3, 4};
    setup();
    hci_con_handle_t box = tv_pair_box();
    int before = fake_box_notified();
    CHECK(tv_frame(TUNNEL_TYPE_TV_INPUT, UP, sizeof UP) == 0);
    CHECK(fake_box_notified() == before + 1 && fake_box_last()[2] == 0x52);
    fake_pass(700);
    CHECK(tv_frame(TUNNEL_TYPE_TV_INPUT, UP, sizeof UP) == 0); // still held
    fake_pass(700);
    CHECK(fake_box_notified() == before + 1);
    fake_pass(500); // silence
    CHECK(fake_box_notified() == before + 2 && fake_box_last()[2] == 0);
    CHECK(tv_frame(TUNNEL_TYPE_TV_INPUT, LONG, sizeof LONG) == TUNNEL_ERROR_TOO_SHORT);

    fake_disconnects(box, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    fake_pass(1000);
    CHECK(tv_state() == TUNNEL_TV_STATE_AWAY && fake_advertises()->on);
    CHECK(tv_frame(TUNNEL_TYPE_TV_INPUT, UP, sizeof UP) == 0); // wakes it, once it's back
    box = fake_box_connects(BOX);
    fake_sm_reencrypted(box, ERROR_CODE_SUCCESS);
    fake_pass(900);
    CHECK(tv_frame(TUNNEL_TYPE_TV_INPUT, UP, sizeof UP) == 0);
    fake_pass(1500);
    CHECK(tv_state() == TUNNEL_TV_STATE_READY);
    teardown();
}

static void a_stranger_cant_pair_as_the_box(void)
{
    setup();
    hci_con_handle_t box = tv_pair_box();
    fake_disconnects(box, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    fake_pass(1000);
    int refused = fake_sm_declined();
    box         = fake_box_connects(OTHER);
    fake_sm_asks(SM_EVENT_JUST_WORKS_REQUEST, box);
    CHECK(fake_sm_declined() == refused + 1);
    fake_pass(10000);
    CHECK(hci_connection_for_handle(box)->state == SEND_DISCONNECT);
    CHECK(tv_node_is_box(0, BOX));
    teardown();
}

static void pairing_ends_and_forgetting_makes_a_new_address(void)
{
    static const uint8_t FORGET = TUNNEL_TV_FORGET;
    uint8_t              first[6];
    setup();
    (void)tv_pair_box();
    memcpy(first, fake_advertises()->address, 6);
    CHECK(tv_frame(TUNNEL_TYPE_TV_SET, &FORGET, 1) == 0);
    CHECK(tv_state() == TUNNEL_TV_STATE_NONE && le_device_db_count() == 0);
    fake_reset(); // and the radio went
    fake_pass(1000);
    CHECK(!fake_advertises()->on);
    tv_pair_from_the_window();
    CHECK(fake_advertises()->on && memcmp(first, fake_advertises()->address, 6) != 0);
    fake_pass(120000);
    CHECK(tv_state() == TUNNEL_TV_STATE_NONE && !fake_advertises()->on);
    teardown();
}

static void waking_a_console_waits_for_the_boxs_advertising(void)
{
    const tunnel_switch2_wake_t wake = {.address = {1, 2, 3, 4, 5, 6}, .product_id = 0x2066, .host = {1}};
    setup();
    tv_pair_from_the_window();
    uint8_t own[6];
    memcpy(own, fake_advertises()->address, 6);
    switch2_wake(&wake);
    fake_pass(1000);
    CHECK(fake_advertises()->on && memcmp(fake_advertises()->address, wake.address, 6) == 0);
    fake_pass(5000);
    CHECK(last_status(TUNNEL_TYPE_SWITCH2_WAKE_DONE) == TUNNEL_WAKE_SENT);
    CHECK(fake_advertises()->on && memcmp(fake_advertises()->address, own, 6) == 0);
    teardown();
}
#endif

// =============================================================================
// Main
// =============================================================================

// =============================================================================
// Tests: bonded addresses kept in RAM
// =============================================================================

static void a_strangers_advertisements_read_no_flash(void)
{
    setup();
    bond_record_t pad   = le_bond(PAD, 0x11);
    bond_record_t other = le_bond(OTHER, 0x12);
    CHECK(bonds_store(&pad) == BONDS_STORED && bonds_store(&other) == BONDS_STORED);
    fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, KEYBOARD);
    int before = fake_storage_reads();
    for (int i = 0; i < 100; i++) {
        fake_le_advertises(BD_ADDR_TYPE_LE_PUBLIC, KEYBOARD);
    }
    CHECK(fake_storage_reads() == before);
    // A bonded one is looked up in its own slot only.
    CHECK(bonds_le_is_bonded(BD_ADDR_TYPE_LE_PUBLIC, PAD));
    CHECK(fake_storage_reads() == before + 1);
    teardown();
}

static bool public_bond(const uint8_t address[6])
{
    return bonds_le_is_bonded(BD_ADDR_TYPE_LE_PUBLIC, address);
}

static void bonded_addresses_follow_every_change_here(void)
{
    setup();
    bond_record_t pad   = le_bond(PAD, 0x11);
    bond_record_t other = le_bond(OTHER, 0x12);
    CHECK(!public_bond(PAD));
    CHECK(bonds_store(&pad) == BONDS_STORED);
    CHECK(public_bond(PAD) && !public_bond(OTHER));
    CHECK(!bonds_le_is_bonded(BD_ADDR_TYPE_LE_RANDOM, PAD));
    CHECK(bonds_import(&other));
    CHECK(public_bond(PAD) && public_bond(OTHER));
    pad.as.le.ltk[0] = 0x33; // new keys: removed and added again
    CHECK(bonds_store(&pad) == BONDS_STORED);
    CHECK(public_bond(PAD) && public_bond(OTHER));
    CHECK(bonds_le_forget(BD_ADDR_TYPE_LE_PUBLIC, PAD));
    CHECK(!public_bond(PAD) && public_bond(OTHER));
    CHECK(bonds_store(&pad) == BONDS_STORED && public_bond(PAD));
    CHECK(bonds_le_forget_device(BD_ADDR_TYPE_LE_RANDOM, PRIVATE)); // by its key
    CHECK(!public_bond(PAD) && public_bond(OTHER));
    CHECK(bonds_store(&pad) == BONDS_STORED && public_bond(PAD));
    CHECK(bonds_forget(OTHER));
    CHECK(public_bond(PAD) && !public_bond(OTHER));
    bonds_forget_all();
    CHECK(!public_bond(PAD) && !public_bond(OTHER));
    teardown();
}

static void bonded_addresses_follow_btstacks_own_changes(void)
{
    setup();
    uint8_t address[6];
    memcpy(address, PAD, sizeof address);
    CHECK(!public_bond(PAD));
    for (int i = 0; i < le_device_db_max_count(); i++) {
        address[5] = (uint8_t)(PAD[5] + i);
        fake_sm_stores_bond(BD_ADDR_TYPE_LE_PUBLIC, address);
        CHECK(public_bond(address));
    }
    // One more takes the oldest one's place: the count stays the same.
    address[5]++;
    fake_sm_stores_bond(BD_ADDR_TYPE_LE_PUBLIC, address);
    CHECK(bonds_le_count() == le_device_db_max_count());
    CHECK(public_bond(address) && !public_bond(PAD) && public_bond(OTHER));
    // A bond removed without an event.
    le_device_db_remove(bonds_le_lookup(BD_ADDR_TYPE_LE_PUBLIC, OTHER));
    CHECK(!public_bond(OTHER) && public_bond(address));
    teardown();
}

static void a_missed_change_never_calls_a_stranger_bonded(void)
{
    setup();
    bond_record_t pad = le_bond(PAD, 0x11);
    CHECK(bonds_store(&pad) == BONDS_STORED && public_bond(PAD));
    // Another bond in the same slot, and nobody said so.
    bd_addr_t address;
    sm_key_t  irk = {0};
    memcpy(address, OTHER, sizeof address);
    le_device_db_remove(bonds_le_lookup(BD_ADDR_TYPE_LE_PUBLIC, PAD));
    le_device_db_add(BD_ADDR_TYPE_LE_PUBLIC, address, irk);
    CHECK(!public_bond(PAD));
    CHECK(public_bond(OTHER)); // that was noticed
    teardown();
}

// Refused while another was on its way, a rumble's stop was lost and the
// controller rumbled on (owner's Switch 2, 2026-12-30).
static void a_rumbles_stop_waits_for_the_strength_before_it(void)
{
    setup();
    bond_record_t    pad    = le_bond(PAD, 0x11);
    hci_con_handle_t handle = le_device_in_use(&pad);
    uint16_t         cid    = test_last_id;
    uint8_t          speed  = 100; // the caller's own, which changes under a report on its way
    CHECK(hid_le_send_report(cid, HID_REPORT_TYPE_OUTPUT, 3, &speed, 1));
    speed = 50;
    CHECK(hid_le_send_report(cid, HID_REPORT_TYPE_OUTPUT, 3, &speed, 1));
    speed = 0;
    CHECK(hid_le_send_report(cid, HID_REPORT_TYPE_OUTPUT, 3, &speed, 1));
    CHECK(fake_hids_written(handle) == 100);
    CHECK(fake_hids_written(handle) == 0);
    CHECK(fake_hids_written(handle) == -1);
    teardown();
}

static void the_node_offers_a_service_list(void)
{
    setup();
    // A DualSense reads it as it reconnects, and hangs up without one.
    // It asks for the device ID (0x1200), all attributes.
    static const uint8_t request[] = {0x06, 0, 1, 0, 15, 0x35, 3, 0x19, 0x12, 0x00,
                                      0xFF, 0xFF, 0x35, 5, 0x0A, 0, 0, 0xFF, 0xFF, 0};
    for (int i = 0; i < 2; i++) { // and once more when it comes back again
        uint16_t       size   = 0;
        const uint8_t *answer = fake_asks_service_list(request, sizeof request, &size);
        CHECK(answer != NULL && size > 20);
        CHECK(answer != NULL && answer[0] == 0x07); // a list, not an error (0x01)
        // Its vendor is there: attribute 0x0201.
        bool vendor = false;
        for (uint16_t at = 0; answer != NULL && at + 3 <= size; at++) {
            vendor = vendor || (answer[at] == 0x09 && answer[at + 1] == 0x02 && answer[at + 2] == 0x01);
        }
        CHECK(vendor);
    }
    teardown();
}

#if HID_LE_SPARES_RADIO
// How often another timing was asked for; CHECKs the last, if it's given.
static int timing_asked(uint16_t interval, uint16_t latency)
{
    uint16_t last_interval, last_latency;
    int      asks = fake_le_timing_asked(&last_interval, &last_latency);
    CHECK(interval == 0 || (last_interval == interval && last_latency == latency));
    return asks;
}

static const uint8_t GAMEPAD[] = {0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0}; // as at first
static const uint8_t MOUSE[]   = {0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0xC0};

static void an_idle_mouse_rests_until_it_moves(void)
{
    setup();
    fake_hids_descriptor(MOUSE, sizeof MOUSE);
    bond_record_t    bond   = le_bond(PAD, 0x11);
    hci_con_handle_t handle = le_device_in_use(&bond);
    fake_le_timing(handle, ERROR_CODE_SUCCESS, 6, 15);
    int asks = timing_asked(0, 0);
    fake_pass(20000);
    fake_hids_input(handle);
    fake_pass(29000);
    CHECK(timing_asked(0, 0) == asks); // in use
    fake_pass(2000);
    CHECK(timing_asked(24, 3) == asks + 1); // 30 ms, and sleeping 120 ms as before
    fake_hids_input(handle);                // before the radio did it
    CHECK(timing_asked(6, 15) == asks + 2);
    fake_hids_input(handle);
    CHECK(timing_asked(0, 0) == asks + 2); // once
    fake_le_timing(handle, ERROR_CODE_SUCCESS, 24, 3);
    fake_pass(1000);
    CHECK(timing_asked(6, 15) == asks + 3); // it was refused then: again
    fake_le_timing(handle, ERROR_CODE_SUCCESS, 6, 15);
    fake_pass(20000);
    CHECK(timing_asked(0, 0) == asks + 3);
    fake_pass(12000);
    CHECK(timing_asked(24, 3) == asks + 4); // idle again
    fake_disconnects(handle, ERROR_CODE_REMOTE_USER_TERMINATED_CONNECTION);
    fake_pass(60000);
    CHECK(timing_asked(0, 0) == asks + 4);
    fake_hids_descriptor(GAMEPAD, sizeof GAMEPAD);
    teardown();
}

static void a_mouse_that_wont_rest_is_left_alone(void)
{
    for (int refuses = 0; refuses < 2; refuses++) {
        setup();
        fake_hids_descriptor(MOUSE, sizeof MOUSE);
        bond_record_t    bond   = le_bond(PAD, 0x11);
        hci_con_handle_t handle = le_device_in_use(&bond);
        fake_le_timing(handle, ERROR_CODE_SUCCESS, 6, 0);
        fake_pass(32000);
        int asks = timing_asked(24, 0);
        if (refuses) {
            fake_le_timing(handle, ERROR_CODE_UNSUPPORTED_LMP_PARAMETER_VALUE_UNSUPPORTED_LL_PARAMETER_VALUE, 0, 0);
        } else { // asks for its own back
            fake_le_timing(handle, ERROR_CODE_SUCCESS, 24, 0);
            fake_le_timing(handle, ERROR_CODE_SUCCESS, 9, 0);
        }
        fake_hids_input(handle);
        fake_pass(120000);
        CHECK(timing_asked(0, 0) == asks);
        fake_hids_descriptor(GAMEPAD, sizeof GAMEPAD);
        teardown();
    }
}

static void an_idle_controller_never_rests(void)
{
    setup();
    bond_record_t    bond   = le_bond(PAD, 0x11);
    hci_con_handle_t handle = le_device_in_use(&bond);
    fake_le_timing(handle, ERROR_CODE_SUCCESS, 6, 0);
    int asks = timing_asked(0, 0);
    fake_pass(120000);
    CHECK(timing_asked(0, 0) == asks);
    teardown();
}

static void names_are_asked_for_during_a_search_only(void)
{
    setup();
    CHECK(fake_le_scans() && !fake_le_scans_actively());
    discovery_start_for_service(10);
    CHECK(fake_le_scans_actively());
    fake_pass(11000);
    CHECK(!discovery_active() && !fake_le_scans_actively());
    teardown();
}
#endif

int main(void)
{
#if HID_LE_SPARES_RADIO
    RUN_TEST(an_idle_mouse_rests_until_it_moves);
    RUN_TEST(a_mouse_that_wont_rest_is_left_alone);
    RUN_TEST(an_idle_controller_never_rests);
    RUN_TEST(names_are_asked_for_during_a_search_only);
#endif
    RUN_TEST(the_node_offers_a_service_list);
    RUN_TEST(private_addresses_resolve_with_their_key_only);
    RUN_TEST(le_pairing_forgets_the_old_bond_before_securing_the_link);
    RUN_TEST(le_pairing_by_a_private_address_forgets_the_old_bond_too);
    RUN_TEST(le_pairing_takes_its_own_place_in_a_full_table);
    RUN_TEST(le_pairing_lets_go_of_a_connected_device_first);
    RUN_TEST(pairing_ends_if_the_old_link_doesnt_go);
    RUN_TEST(an_old_bond_pushed_while_pairing_isnt_stored);
    RUN_TEST(the_old_bond_is_stored_again_after_a_failed_pairing);
    RUN_TEST(the_next_connect_waits_for_a_cancelled_ones_end);
    RUN_TEST(a_cancel_without_an_end_doesnt_block_connecting);
    RUN_TEST(a_device_that_refuses_its_keys_is_dropped_and_left_alone);
    RUN_TEST(the_service_hears_when_a_chosen_device_cant_be_used);
    RUN_TEST(a_device_refused_once_isnt_refused_again_weeks_later);
    RUN_TEST(pairing_a_device_ends_the_services_connect_to_it);
    RUN_TEST(a_waiting_connect_doesnt_start_while_pairing);
    RUN_TEST(a_link_that_goes_by_itself_isnt_held_against_the_device);
    RUN_TEST(a_paired_address_that_pairs_anew_is_refused);
    RUN_TEST(a_paired_address_that_pairs_anew_is_asked_about);
    RUN_TEST(a_paired_device_that_lost_its_key_pairs_from_the_window);
    RUN_TEST(a_device_refused_by_the_owner_is_asked_about_weeks_later);
    RUN_TEST(classic_pairing_lets_go_of_a_connected_device_first);
    RUN_TEST(classic_pairing_waits_for_the_scan_to_end);
    RUN_TEST(a_scan_that_never_says_it_ended_doesnt_block_pairing);
    RUN_TEST(an_earlier_attempts_failure_doesnt_end_the_next);
    RUN_TEST(cancelling_a_classic_pairing_keeps_the_old_bond);
    RUN_TEST(a_device_that_opens_hid_again_is_announced_again);
    RUN_TEST(a_classic_device_is_announced_with_its_ids);
    RUN_TEST(a_device_that_calls_and_cant_be_used_is_logged);
    RUN_TEST(a_device_whose_call_failed_is_answered_the_other_way);
    RUN_TEST(a_scan_started_again_looks_for_classic_devices_too);
    RUN_TEST(a_scan_names_a_switch2_controller);
    RUN_TEST(a_switch2_controller_is_forgotten_with_all_the_others);
    RUN_TEST(the_node_wakes_a_console_as_its_controller);
#if BLUETEETH_TV
    RUN_TEST(a_tv_box_pairs_beside_the_controllers);
    RUN_TEST(keys_reach_the_box_and_never_stick);
    RUN_TEST(a_stranger_cant_pair_as_the_box);
    RUN_TEST(pairing_ends_and_forgetting_makes_a_new_address);
    RUN_TEST(waking_a_console_waits_for_the_boxs_advertising);
#endif
    RUN_TEST(a_strangers_advertisements_read_no_flash);
    RUN_TEST(bonded_addresses_follow_every_change_here);
    RUN_TEST(bonded_addresses_follow_btstacks_own_changes);
    RUN_TEST(a_missed_change_never_calls_a_stranger_bonded);
    RUN_TEST(a_rumbles_stop_waits_for_the_strength_before_it);
    return test_harness_summary();
}
