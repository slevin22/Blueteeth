/*
 * Pairing from the window and bond sync (protocol/tunnel.md §12): the
 * service's scans, one PAIR at a time with its progress, passkey prompts and
 * result, and copying bonds between nodes. Also pairing from the BOOTSEL
 * button, and asking the owner about unknown devices (§17): both end in the
 * same kind of pairing, reported to the service the same way.
 *
 * hid_classic, hid_le and discovery report what happens through the hooks
 * below; without the tunnel (the M1 image) they compile to nothing, and the
 * prompt hook returns false so the caller answers as it always did.
 *
 * Bond records carry link keys: nothing here prints or logs them.
 *
 * Everything runs on the BTstack run loop.
 */

#ifndef PAIRING_H
#define PAIRING_H

#include <stdbool.h>
#include <stdint.h>

#include "btstack.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"

#if BLUETEETH_USB_LINK

// =============================================================================
// Public API: frames from the service (tunnel_node)
// =============================================================================

// Acts on a §12 frame (types 0x30–0x3F). Returns 0, or the TUNNEL_ERROR_*
// code to answer it with.
uint8_t pairing_on_frame(const tunnel_frame_t *frame);

// Whether a PAIR is running.
bool pairing_busy(void);

// =============================================================================
// Public API: the BOOTSEL button (§17)
// =============================================================================

// A short press: looks for about 20 s and pairs the first device found in
// pairing mode (discovery decides which), unless node setting 0x09 is off,
// a pairing already runs, or Bluetooth is off. Returns whether it started.
bool pairing_button_start(void);

// A long press: stops the button's looking, or the pairing it started.
// Returns whether there was one.
bool pairing_button_cancel(void);

// Whether the button's looking or pairing is under way (the light blinks fast).
bool pairing_button_busy(void);

// =============================================================================
// Public API: unknown devices (§17)
// =============================================================================

// Whether `address` is being paired (from the window, the button, or an
// allowed unknown device): a link to it isn't an unknown device's. For an LE
// device paired by a private address, its old bond's address counts too.
bool pairing_expects(const uint8_t address[6]);

// Whether `address` is being paired and its links from before are still being
// dropped: it isn't let back in until the pairing connects to it.
bool pairing_letting_go(const uint8_t address[6]);

// Whether an unknown device at `address` may be asked about: node setting
// 0x0A says ask, the service is there, no pairing runs, nothing else is
// being asked, and this device wasn't refused in the last minute.
bool pairing_unknown_may_ask(const uint8_t address[6]);

// Asks the owner (UNKNOWN_DEVICE), and waits up to 20 s. True: asked (or
// being asked already); the answer comes back to hid_classic_unknown_answer
// for Classic, or starts pairing for LE. False: refuse now.
bool pairing_unknown_ask(const tunnel_unknown_device_t *device);

// The device being asked about went away (its link dropped).
void pairing_unknown_gone(const uint8_t address[6]);

// =============================================================================
// Public API: hooks
// =============================================================================

// discovery: a device seen by a scan the service started, and the end of it.
void pairing_scan_result(const tunnel_scan_result_t *result);
void pairing_scan_done(uint8_t status);

// discovery: the button's looking found a device to pair (it has stopped),
// or ended without one (TUNNEL_SCAN_DONE_*).
void pairing_button_found(uint8_t transport, uint8_t address_type, const uint8_t address[6]);
void pairing_button_ended(uint8_t status);

// The device being paired has a link (`handle`), or is being connected
// again (Classic boot-mode retry: the old link's end isn't a failure).
void pairing_connected(const uint8_t address[6], hci_con_handle_t handle);
void pairing_retrying(const uint8_t address[6]);

// The link is secured (or needs no security): reading what the device is.
void pairing_secured(const uint8_t address[6]);

// Pairing with `address` failed; `hci_status` is the Bluetooth status or
// reason (0x04 for "didn't answer").
void pairing_failed(const uint8_t address[6], uint8_t hci_status);

// The stack asks for user interaction (TUNNEL_PROMPT_*). Returns true if
// `address` is being paired from the window: the prompt went to the service,
// which answers with PAIR_INPUT. False: the caller answers by itself.
// `handle` is the LE connection (HCI_CON_HANDLE_INVALID for Classic).
bool pairing_prompt(const uint8_t address[6], hci_con_handle_t handle, uint8_t kind,
                    uint32_t passkey);

// tunnel_node announced `address` with DEV_CONNECTED.
void pairing_device_up(const uint8_t address[6]);

#else

static inline void pairing_scan_result(const tunnel_scan_result_t *result)
{
    (void)result;
}
static inline void pairing_scan_done(uint8_t status)
{
    (void)status;
}
static inline void pairing_button_found(uint8_t transport, uint8_t address_type,
                                        const uint8_t address[6])
{
    (void)transport, (void)address_type, (void)address;
}
static inline void pairing_button_ended(uint8_t status)
{
    (void)status;
}
static inline bool pairing_expects(const uint8_t address[6])
{
    (void)address;
    return false;
}
static inline bool pairing_letting_go(const uint8_t address[6])
{
    (void)address;
    return false;
}
static inline bool pairing_unknown_may_ask(const uint8_t address[6])
{
    (void)address;
    return false;
}
static inline bool pairing_unknown_ask(const tunnel_unknown_device_t *device)
{
    (void)device;
    return false;
}
static inline void pairing_unknown_gone(const uint8_t address[6])
{
    (void)address;
}
static inline void pairing_connected(const uint8_t address[6], hci_con_handle_t handle)
{
    (void)address, (void)handle;
}
static inline void pairing_retrying(const uint8_t address[6])
{
    (void)address;
}
static inline void pairing_secured(const uint8_t address[6])
{
    (void)address;
}
static inline void pairing_failed(const uint8_t address[6], uint8_t hci_status)
{
    (void)address, (void)hci_status;
}
static inline bool pairing_prompt(const uint8_t address[6], hci_con_handle_t handle, uint8_t kind,
                                  uint32_t passkey)
{
    (void)address, (void)handle, (void)kind, (void)passkey;
    return false;
}

#endif

#endif // PAIRING_H
