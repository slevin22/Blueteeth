/*
 * Choosing a room (protocol/tunnel.md §14, docs/room-choosing.md): which
 * node a device connects to when several hear it.
 *
 * - LE: in mode 1 (the service decides) the node doesn't connect to bonded
 *   devices on its own. It reports them with ADV_SEEN and connects when the
 *   service sends CONNECT. Mode 1 holds only while the service link is up;
 *   the node falls back to mode 0 (first come) when it drops, and every SYNC
 *   starts at mode 0 until an ARBITRATION says otherwise.
 * - Classic: a new incoming link is sampled for about 1.5 s; one averaging
 *   below the threshold (node setting 0x04) is dropped with LINK_WEAK, and
 *   the device's connection requests are refused for a while (0x05). Never
 *   mid-session.
 * - Handoff (experimental, off by default, 0x06–0x08): a connected device
 *   whose once-a-second reading averages below the threshold is let go with
 *   HANDOFF, and this node leaves it alone for the cooldown unless the
 *   service sends CONNECT for it. Only kinds of device key 0x0E lets move,
 *   unless the service's HANDOFF_OVERRIDES says otherwise for a device.
 *
 * Refusals always run out, so a device is never locked out. Without the
 * tunnel (the M1 image) everything here compiles to nothing: first come, no
 * checks.
 *
 * Everything runs on the BTstack run loop.
 */

#ifndef ROOM_H
#define ROOM_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"
#include "hid_kind.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"

#if BLUETEETH_USB_LINK

// =============================================================================
// Public API: tunnel_node
// =============================================================================

// A SYNC: back to mode 0 until the service sends ARBITRATION.
void room_on_sync(void);

// ARBITRATION, CONNECT or HANDOFF_OVERRIDES. Returns 0, or the
// TUNNEL_ERROR_* to answer with.
uint8_t room_on_frame(const tunnel_frame_t *frame);

// Device `dev` (tunnel_node's index) was announced: its readings start over.
// `kind` (from its report descriptor) decides, with key 0x0E and its own
// choice, whether it may be handed off.
void room_link_up(uint8_t dev, hid_kind_t kind);

// One of the once-a-second readings for device `dev` (LINK_QUALITY's), on
// link `handle`. `address` is the one it was announced with.
void room_link_rssi(uint8_t dev, uint8_t transport, const uint8_t address[6],
                    hci_con_handle_t handle, int8_t rssi);

// Prints the mode, refusals and pending connections (console `usb`).
void room_print_status(void);

// =============================================================================
// Public API: pairing
// =============================================================================

// An LE device is about to be paired: a CONNECT for it ends with
// CONNECT_FAILED, so its deadline doesn't cancel the pairing's own attempt.
// Call it before cancelling hid_le's.
void room_pairing_starts(const uint8_t address[6], const uint8_t identity[6]);

// =============================================================================
// Public API: hid_le
// =============================================================================

// Whether the service decides LE connections now (mode 1 with the link up).
bool room_service_decides(void);

// A bonded device (or one of our Switch 2 controllers) advertised: report it
// (mode 1). `adv_*` is the address it advertised with, `id_*` its identity
// (the bond's address; the same unless it's a private address). `kind` is
// TUNNEL_ADV_*.
void room_le_heard(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type, const uint8_t id[6],
                   int8_t rssi, uint8_t kind, bool switch2);

// A resolvable private address advertised (mode 1). True if there's nothing
// more to do: it's known to belong to a bond (and was reported), or known
// not to. False: resolve it (sm_address_resolution_lookup), then call
// room_le_resolved or room_le_not_ours.
bool room_le_heard_private(uint8_t adv_type, const uint8_t adv[6], int8_t rssi, uint8_t kind);
void room_le_resolved(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type, const uint8_t id[6]);
void room_le_not_ours(uint8_t adv_type, const uint8_t adv[6]);

// Whether this node is refusing the device for now (after LINK_WEAK or a
// handoff). LE: checked before connecting on its own, by identity address.
bool room_refusing(uint8_t transport, const uint8_t address[6]);

// hid_le's connection attempt to `address` ended: status 0 connected,
// anything else failed. And: hid_le can start another connection.
void room_le_connect_result(const uint8_t address[6], uint8_t status);
void room_le_idle(void);

// A connected LE device turned out to be unusable here (its keys refused, or
// its HID service unreadable) and is being dropped: it's left alone for the
// refuse time (key 0x05), and in mode 1 the service gets CONNECT_FAILED.
void room_le_unusable(uint8_t address_type, const uint8_t address[6], hci_con_handle_t handle);

// =============================================================================
// Public API: hid_classic
// =============================================================================

// A device connected to us (an incoming link). Returns true if its signal is
// being checked: hid_classic waits for hid_classic_signal_ok() before
// announcing it. False: no check (off, or no room for one).
bool room_classic_check_start(hci_con_handle_t handle, const uint8_t address[6]);

// The link went away. Returns whether its signal was still being checked.
bool room_classic_link_gone(hci_con_handle_t handle);

#else

static inline bool room_service_decides(void)
{
    return false;
}
static inline void room_le_heard(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type,
                                 const uint8_t id[6], int8_t rssi, uint8_t kind, bool switch2)
{
    (void)adv_type, (void)adv, (void)id_type, (void)id, (void)rssi, (void)kind, (void)switch2;
}
static inline bool room_le_heard_private(uint8_t adv_type, const uint8_t adv[6], int8_t rssi,
                                         uint8_t kind)
{
    (void)adv_type, (void)adv, (void)rssi, (void)kind;
    return false;
}
static inline void room_le_resolved(uint8_t adv_type, const uint8_t adv[6], uint8_t id_type,
                                    const uint8_t id[6])
{
    (void)adv_type, (void)adv, (void)id_type, (void)id;
}
static inline void room_le_not_ours(uint8_t adv_type, const uint8_t adv[6])
{
    (void)adv_type, (void)adv;
}
static inline bool room_refusing(uint8_t transport, const uint8_t address[6])
{
    (void)transport, (void)address;
    return false;
}
static inline void room_le_connect_result(const uint8_t address[6], uint8_t status)
{
    (void)address, (void)status;
}
static inline void room_le_idle(void) {}
static inline void room_le_unusable(uint8_t address_type, const uint8_t address[6],
                                    hci_con_handle_t handle)
{
    (void)address_type, (void)address, (void)handle;
}
static inline bool room_classic_check_start(hci_con_handle_t handle, const uint8_t address[6])
{
    (void)handle, (void)address;
    return false;
}
static inline bool room_classic_link_gone(hci_con_handle_t handle)
{
    (void)handle;
    return false;
}

#endif

#endif // ROOM_H
