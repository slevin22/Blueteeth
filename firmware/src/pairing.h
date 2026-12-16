/*
 * Pairing from the window and bond sync (protocol/tunnel.md §12): the
 * service's scans, one PAIR at a time with its progress, passkey prompts and
 * result, and copying bonds between nodes.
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

#if ROAMBA_USB_LINK

// =============================================================================
// Public API: frames from the service (tunnel_node)
// =============================================================================

// Acts on a §12 frame (types 0x30–0x3F). Returns 0, or the TUNNEL_ERROR_*
// code to answer it with.
uint8_t pairing_on_frame(const tunnel_frame_t *frame);

// Whether a PAIR is running.
bool pairing_busy(void);

// =============================================================================
// Public API: hooks
// =============================================================================

// discovery: a device seen by a scan the service started, and the end of it.
void pairing_scan_result(const tunnel_scan_result_t *result);
void pairing_scan_done(uint8_t status);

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
