/*
 * Switch 2 controllers (Joy-Con 2, Pro Controller 2, NSO GameCube) over
 * BLE. They aren't HID over GATT: they have Nintendo's own GATT service and
 * drop the link if asked to pair (SMP). So the node connects without
 * security, finds the service's characteristics and relays them to the
 * service as a tunnel device with a made-up vendor report descriptor
 * (research docs/research/controllers-nintendo.md §9, §13):
 *
 *   Report 0x05 in:  input report 0x05 notifications (the common state)
 *   Report 0x06 in:  command response notifications
 *   Report 0x01 out: written to the vibration characteristic as given
 *   Report 0x02 out: written to the command characteristic as given
 *
 * The service runs the controller's init over these. The device's tunnel
 * id is SWITCH2_ID_FLAG | the connection handle, apart from the HID client
 * ids hid_le uses on the same transport.
 *
 * A controller is connected when `pair` names it (sync pressed), and then
 * again whenever it advertises until the node restarts. One that has done
 * Nintendo's own pairing with this node (its advert carries our address) is
 * connected too.
 *
 * hid_le owns scanning and connecting; it calls in here for Switch 2
 * adverts and links. Everything runs on the BTstack run loop.
 */

#ifndef SWITCH2_H
#define SWITCH2_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    SWITCH2_ID_FLAG = 0x8000,

    SWITCH2_REPORT_STATE     = 0x05,
    SWITCH2_REPORT_RESPONSE  = 0x06,
    SWITCH2_REPORT_VIBRATION = 0x01,
    SWITCH2_REPORT_COMMAND   = 0x02,
};

// =============================================================================
// Public API
// =============================================================================

// Looks at an advert. Returns true if it's from a Switch 2 controller (so
// hid_le leaves it alone); `*connect` says whether to connect to it now.
bool switch2_on_advertisement(uint8_t address_type, const bd_addr_t address, const uint8_t *ad,
                              uint8_t ad_len, int8_t rssi, bool *connect);

// The name of the Switch 2 controller whose advert this is ("Joy-Con 2 (R)"),
// or NULL. They don't advertise a name themselves.
const char *switch2_advert_name(const uint8_t *ad, uint8_t ad_len);

// Whether `address` is a Switch 2 controller seen advertising. `pair` uses
// this to connect it as one; it's then connected whenever it advertises.
bool switch2_claim(const bd_addr_t address);

// Whether `address` is a Switch 2 controller this node connects (claimed by
// `pair`, remembered, or paired with this node's address): the Switch 2
// version of "bonded".
bool switch2_is_ours(const bd_addr_t address);

// hid_le connected to a Switch 2 controller, or the link went away.
void switch2_connected(hci_con_handle_t handle, uint8_t address_type, const bd_addr_t address);
void switch2_disconnected(hci_con_handle_t handle, uint8_t reason);

// Whether tunnel device id `id` (LE transport) is a Switch 2 controller.
bool switch2_is_id(uint16_t id);

// The made-up report descriptor every Switch 2 controller is announced with.
const uint8_t *switch2_descriptor(uint16_t *length);

// Writes an output report (report 0x01 or 0x02, see above). `data` is
// written at once. Returns false if it can't be.
bool switch2_send_report(uint16_t id, uint8_t report_id, uint8_t *data, uint16_t length);

// Forgets the Switch 2 controllers remembered from `pair` (`forget all`).
void switch2_forget_all(void);

// Forgets one controller remembered from `pair`. Returns whether it was.
bool switch2_forget(const bd_addr_t address);

#endif // SWITCH2_H
