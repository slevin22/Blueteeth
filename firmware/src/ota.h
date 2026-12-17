/*
 * Firmware updates over the tunnel (docs/ota.md).
 *
 * The node writes a new image into the partition it isn't running from,
 * checks its SHA-256 and the signature by the PC whose public key it was
 * built with (fw_sign.h, docs/ota.md §9), refuses versions older than it
 * runs or has run, and restarts into it on trial ("try before you buy").
 * The new image confirms itself once the service is talking to it; if it
 * never does, the bootrom goes back to the old image.
 */
#ifndef BLUETEETH_OTA_H
#define BLUETEETH_OTA_H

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
    OTA_READY_UNSIGNED = 5, // no signature, or not by the embedded key
    OTA_READY_TOO_OLD  = 6, // older than the node runs or has run
    OTA_READY_UNSUPPORTED = 7, // this board takes updates by USB drive only (Pico W)
    // The signature check couldn't run (out of memory): nothing installed, try
    // again. The chunk field holds the largest free memory block, or 0.
    OTA_READY_UNCHECKED = 8,

    OTA_ACK_OK          = 0,
    OTA_ACK_OUT_OF_ORDER = 1,
    OTA_ACK_FLASH_ERROR = 2,
    OTA_ACK_NOT_STARTED = 3,

    OTA_DONE_OK          = 0,
    OTA_DONE_BAD_HASH    = 1,
    OTA_DONE_BAD_SIZE    = 2,
    OTA_DONE_FLASH_ERROR = 3,
    OTA_DONE_NOT_STARTED = 4,
    OTA_DONE_BAD_SIGNATURE = 5,
    OTA_DONE_WRONG_BOARD   = 6, // built for another board (fw_image.h)
    OTA_DONE_UNCHECKED     = 7, // the signature check couldn't run (out of memory)
};

// Whether this board takes updates over the tunnel: the RP2350's A/B
// partitions and trial boot. The RP2040 (Pico W) has neither; it is updated
// by its USB drive (BOOTSEL) only (docs/boards.md).
#if PICO_RP2040
#define OTA_SUPPORTED 0
#else
#define OTA_SUPPORTED 1
#endif

// Call once at start-up: notes whether this boot is a trial of a new image.
void ota_init(void);

// The service is talking to us: confirms a trial image (rom_explicit_buy).
void ota_service_reached(void);

// A new session with the service (SYNC): an update the last one left
// unfinished is given up.
void ota_session_started(void);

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
