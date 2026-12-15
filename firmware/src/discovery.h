/*
 * The console's `scan` command: a timed Classic inquiry plus a log of LE
 * advertisers, remembered so `pair <address>` knows each device's transport
 * and LE address type.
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

// Starts a scan of about 10 s, forgetting the previous results.
void discovery_start(void);

// Whether a scan is running.
bool discovery_active(void);

// Records an LE advertising report; hid_le calls this while a scan runs.
void discovery_on_le_report(uint8_t address_type, const uint8_t address[6], int8_t rssi,
                            const uint8_t *ad_data, uint8_t ad_len);

// Looks up a device found by the last scan. False if it wasn't seen.
bool discovery_lookup(const uint8_t address[6], bool *is_le, uint8_t *address_type);

#endif // DISCOVERY_H
