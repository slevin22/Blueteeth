/*
 * Firmware updates over the tunnel (docs/ota.md).
 *
 * The node writes a new image into the partition it isn't running from,
 * checks its SHA-256, and restarts into it on trial ("try before you buy").
 * The new image confirms itself once the service is talking to it; if it
 * never does, the bootrom goes back to the old image.
 */
#ifndef ROAMBA_OTA_H
#define ROAMBA_OTA_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    OTA_CHUNK = 1024, // largest UPDATE_DATA chunk accepted
};

// Status values (protocol/tunnel.md §9).
enum {
    OTA_READY_OK       = 0,
    OTA_READY_BUSY     = 1,
    OTA_READY_TOO_BIG  = 2,
    OTA_READY_NO_TABLE = 3,
    OTA_READY_BAD      = 4,

    OTA_ACK_OK          = 0,
    OTA_ACK_OUT_OF_ORDER = 1,
    OTA_ACK_FLASH_ERROR = 2,
    OTA_ACK_NOT_STARTED = 3,

    OTA_DONE_OK          = 0,
    OTA_DONE_BAD_HASH    = 1,
    OTA_DONE_BAD_SIZE    = 2,
    OTA_DONE_FLASH_ERROR = 3,
    OTA_DONE_NOT_STARTED = 4,
};

// Call once at start-up: notes whether this boot is a trial of a new image.
void ota_init(void);

// The service is talking to us: confirms a trial image (rom_explicit_buy).
void ota_service_reached(void);

// UPDATE_BEGIN: fills `reply` (status u8, chunk u16 LE); returns its length.
size_t ota_on_begin(const uint8_t *payload, size_t length, uint8_t *reply);

// UPDATE_DATA: fills `reply` (next offset u32 LE, status u8); returns its length.
size_t ota_on_data(const uint8_t *payload, size_t length, uint8_t *reply);

// UPDATE_END: verifies; returns the UPDATE_DONE status. On OTA_DONE_OK the
// caller sends UPDATE_DONE, then calls ota_restart() shortly after.
uint8_t ota_on_end(void);

// Restarts into the newly written partition. Doesn't return.
void ota_restart(void);

// Whether an update is being received or waits for its restart (the
// BOOTSEL button isn't read meanwhile: reading it pauses flash access).
bool ota_busy(void);

// Console: partition and update state.
void ota_print_status(void);

// Whether the watchdog restarted the node (its main loop had stopped), once.
bool ota_take_watchdog_restart(void);

#endif
