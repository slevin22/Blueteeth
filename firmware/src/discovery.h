/*
 * Finding devices to pair: a timed Classic inquiry plus the LE adverts heard
 * meanwhile. Started by the console's `scan` (printed, remembered so
 * `pair <address>` knows each device's transport and LE address type) or by
 * the service's SCAN_START (each device also sent as a SCAN_RESULT,
 * protocol/tunnel.md §12).
 */

#ifndef DISCOVERY_H
#define DISCOVERY_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Registers for inquiry events. Call once before the radio starts.
void discovery_init(void);

// Console `scan`: about 10 s, forgetting the previous results.
void discovery_start(void);

// SCAN_START: `seconds` 1–60 (0 = 20). A scan already running ends first
// (SCAN_DONE "stopped"). With Bluetooth off it ends at once (SCAN_DONE
// "Bluetooth off").
void discovery_start_for_service(uint8_t seconds);

// Ends a running scan; a service scan reports `status`
// (TUNNEL_SCAN_DONE_*). Nothing if none is running.
void discovery_stop(uint8_t status);

// Whether a scan is running.
bool discovery_active(void);

// Records an LE advertising report; hid_le calls this while a scan runs.
// `event_type` is the advertising report's (0 ADV_IND ... 4 SCAN_RSP).
void discovery_on_le_report(uint8_t event_type, uint8_t address_type, const uint8_t address[6],
                            int8_t rssi, const uint8_t *ad_data, uint8_t ad_len);

// Looks up a device found by the last scan. False if it wasn't seen.
bool discovery_lookup(const uint8_t address[6], bool *is_le, uint8_t *address_type);

#endif // DISCOVERY_H
