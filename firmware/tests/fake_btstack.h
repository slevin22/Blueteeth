/*
 * A stand-in for the parts of BTstack the node's Bluetooth modules call, for
 * host tests: links, connection attempts, bonds and timers behave as in
 * BTstack 501e6d2b (the version the Pico SDK 2.2.0 carries), and a test plays
 * the radio and the devices. BTstack's own bond tables run on a store in memory.
 */

#ifndef FAKE_BTSTACK_H
#define FAKE_BTSTACK_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"

// =============================================================================
// The test's side
// =============================================================================

// Bluetooth on, nothing connected, nothing stored, no timers.
void fake_reset(void);

// A device opens the node's service list, asks (an SDP request) and closes
// it: the answer, or NULL if the node refuses.
const uint8_t *fake_asks_service_list(const uint8_t *request, uint16_t size, uint16_t *answer_size);

// Lets time pass, running the timers that come due.
void fake_pass(uint32_t ms);

// Tells the modules the radio's state (HCI_STATE_*), as an event does.
void fake_radio_state(uint8_t state);

// How many times a tag has been read from the store in memory, which on a
// node is flash.
int fake_storage_reads(void);

// Whether a timer was added while it was already in the list, which breaks
// BTstack's.
bool fake_timer_added_twice(void);

// LE: what is being connected to (false: nothing), and the attempt's end. A
// cancelled attempt ends with fake_le_cancel_ends().
bool             fake_le_connecting(bd_addr_t address);
hci_con_handle_t fake_le_connects(void);
void             fake_le_cancel_ends(void);
bool             fake_le_was_cancelled(void);
void             fake_le_advertises(uint8_t address_type, const uint8_t address[6]);
void             fake_le_advertises_data(const uint8_t address[6], const uint8_t *data, uint8_t length);

// What the node itself advertises, by direct commands.
typedef struct {
    uint8_t address[6];
    uint8_t address_type;
    uint8_t type;
    uint8_t data[31];
    uint8_t length;
    bool    on;
    int     starts;
    int     while_scanning; // refused for that
} fake_advertising_t;
const fake_advertising_t *fake_advertises(void);
bool                      fake_le_scans(void);

// A TV box: it connects to what the node advertises, and what it is sent. Whether BTstack names the random address
// as the node's own, and whether links are refused a pairing.
hci_con_handle_t fake_box_connects(const uint8_t address[6]);
void             fake_box_bonds(hci_con_handle_t handle, const uint8_t address[6]);
void             fake_sm_asks(uint8_t event, hci_con_handle_t handle);
int              fake_box_notified(void);
const uint8_t   *fake_box_last(void);
bool             fake_names_random_address(void);
int              fake_sm_declined(void);

// The Security Manager: the bond slot of a link (-1 none), whether pairing or
// encryption was asked for on it, and the slot the link's device had then.
void fake_sm_set_index(hci_con_handle_t handle, int index);
int  fake_sm_requests(void);
void fake_sm_reencrypted(hci_con_handle_t handle, uint8_t status);
void fake_sm_paired(hci_con_handle_t handle, uint8_t status);

// BTstack stores a bond itself, as when a pairing ends: in the oldest one's
// place if the table is full. The event for it follows.
void fake_sm_stores_bond(uint8_t address_type, const uint8_t address[6]);

// The HID service of an LE link has been read (or not).
void fake_hids_connected(hci_con_handle_t handle, uint8_t status);

// The report descriptor devices have from now on. An input report from one.
void fake_hids_descriptor(const uint8_t *descriptor, uint16_t length);
void fake_hids_input(hci_con_handle_t handle);

// A link's timing changed, or not (`status`); how often another was asked for,
// and the last. Whether the scan asks for names.
void fake_le_timing(hci_con_handle_t handle, uint8_t status, uint16_t interval, uint16_t latency);
int  fake_le_timing_asked(uint16_t *interval, uint16_t *latency);
bool fake_le_scans_actively(void);

// The report on its way to an LE device has arrived: its first byte, or -1 if
// there is none.
int fake_hids_written(hci_con_handle_t handle);

// Classic: the outgoing attempt, incoming connections, and pairing.
bool             fake_classic_connecting(bd_addr_t address);
bool             fake_classic_cancelled(void);
hci_con_handle_t fake_classic_connects(void);
bool             fake_classic_requests(const uint8_t address[6]); // whether it's let in
hci_con_handle_t fake_classic_comes_in(const uint8_t address[6]);
void             fake_classic_asks_to_pair(const uint8_t address[6]);
uint8_t          fake_classic_role(void); // asked for in the last answer
int              fake_classic_encryption_asked(void);
int              fake_classic_accepted(void); // confirmations said yes to
int              fake_classic_refused(void);  // ...and no
void             fake_hid_opens(hci_con_handle_t handle, uint16_t cid);
void             fake_hid_closes(uint16_t cid);
void             fake_name_arrives(const uint8_t address[6], const char *name);

// Classic: the Device ID record devices have (NULL: none).
typedef struct {
    uint16_t source, vendor, product, version;
} fake_device_id_t;
void fake_classic_device_id(const fake_device_id_t *device_id);

// Whether the node has asked for the link to be dropped; and its end.
bool fake_is_dropping(hci_con_handle_t handle);
void fake_disconnects(hci_con_handle_t handle, uint8_t reason);

// What the radio was last told of a link's right of way: 1 before the others.
uint8_t fake_sound_first(void);

// The Classic inquiry: running, and the end of one that was stopped.
bool fake_inquiring(void);
void fake_inquiry_ends(void);

#endif
