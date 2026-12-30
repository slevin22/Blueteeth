/*
 * Changing the Wi-Fi network from the window. See wifi_change.h.
 */

#include "wifi_change.h"

#include <stdio.h>
#include <string.h>

#include "storage.h"

// =============================================================================
// Constants and types
// =============================================================================

// The network of a change under way ("Roam WiFi Trial"), and how the last one
// went ("Roam WiFi Result").
#define WIFI_TRIAL_TAG \
    (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'T' << 8) | 'R')
#define WIFI_RESULT_TAG \
    (((uint32_t)'R' << 24) | ((uint32_t)'W' << 16) | ((uint32_t)'R' << 8) | 'S')

enum {
    WIFI_CHANGE_ID     = 4,
    WIFI_CHANGE_HEADER = WIFI_CHANGE_ID + 1, // then flags
    WIFI_FLAG_TEST     = 0x01,
    // CYW43_LINK_*, which this file doesn't include.
    LINK_JOINING = 1,
    LINK_NOIP    = 2,
    LINK_UP      = 3,
};

// As stored.
typedef struct {
    uint8_t        id[WIFI_CHANGE_ID];
    uint8_t        test;
    wifi_network_t network;
} wifi_trial_t;

typedef struct {
    uint8_t id[WIFI_CHANGE_ID];
    uint8_t state;
    int8_t  why;
} wifi_result_t;

_Static_assert(sizeof(wifi_result_t) == WIFI_CHANGE_REPORT, "WIFI_CHANGE_STATE's layout");

typedef enum { CHANGE_IDLE, CHANGE_ANSWERING, CHANGE_TRYING } change_state_t;

// =============================================================================
// State
// =============================================================================

static change_state_t change_state;
static uint32_t       change_since_ms;
static uint32_t       change_up_ms;
static bool           change_up;
static bool           change_reached;
static int8_t         change_best; // how far it got, for `why`
static wifi_result_t  change_last;
static bool           change_any;

// =============================================================================
// Helpers
// =============================================================================

// For memory that held a password: not left out by the compiler.
static void change_wipe(void *data, size_t size)
{
    volatile uint8_t *p = data;
    while (size-- > 0) {
        *p++ = 0;
    }
}

static bool change_load(wifi_trial_t *trial)
{
    return storage_get(WIFI_TRIAL_TAG, trial, sizeof *trial) == (int)sizeof *trial &&
           wifi_store_valid(&trial->network);
}

static void change_end(uint8_t state, int8_t why)
{
    change_state      = CHANGE_IDLE;
    change_last.state = state;
    change_last.why   = why;
    // The result first: cut off in between, start-up sees the trial again.
    storage_set(WIFI_RESULT_TAG, &change_last, sizeof change_last);
    storage_delete(WIFI_TRIAL_TAG);
}

// The network on trial becomes the stored one.
static bool change_store(void)
{
    wifi_trial_t trial;
    bool         ok = change_load(&trial) && wifi_store_put(&trial.network);
    change_wipe(&trial, sizeof trial);
    return ok;
}

// Reads WIFI_CHANGE: id, flags, then as WIFI_SETUP. False if it isn't valid.
static bool change_read(const uint8_t *p, size_t n, wifi_trial_t *trial)
{
    memset(trial, 0, sizeof *trial);
    if (n < WIFI_CHANGE_HEADER) {
        return false;
    }
    memcpy(trial->id, p, WIFI_CHANGE_ID);
    trial->test = p[WIFI_CHANGE_ID] & WIFI_FLAG_TEST;
    p += WIFI_CHANGE_HEADER;
    n -= WIFI_CHANGE_HEADER;
    // The name's length first: the password's length byte is read only once
    // it's known to be there.
    if (n < 2 || p[0] > WIFI_MAX_SSID || n < (size_t)2 + p[0] ||
        p[1 + p[0]] > WIFI_MAX_PASSWORD || n != (size_t)2 + p[0] + p[1 + p[0]]) {
        return false;
    }
    trial->network.ssid_length     = p[0];
    trial->network.password_length = p[1 + p[0]];
    memcpy(trial->network.ssid, &p[1], p[0]);
    memcpy(trial->network.password, &p[2 + p[0]], p[1 + p[0]]);
    return memchr(trial->network.ssid, '\0', trial->network.ssid_length) == NULL &&
           memchr(trial->network.password, '\0', trial->network.password_length) == NULL &&
           wifi_store_valid(&trial->network);
}

// =============================================================================
// Public API
// =============================================================================

void wifi_change_init(void)
{
    change_state = CHANGE_IDLE;
    change_any   = storage_get(WIFI_RESULT_TAG, &change_last, sizeof change_last) ==
                 (int)sizeof change_last;
    wifi_trial_t trial;
    if (change_load(&trial)) {
        wifi_network_t stored;
        bool same = wifi_store_load(&stored) && memcmp(&stored, &trial.network, sizeof stored) == 0;
        memcpy(change_last.id, trial.id, sizeof change_last.id);
        change_any = true;
        if (!trial.test) {
            // Asked for without a test: a power cut doesn't undo that.
            bool ok = same || wifi_store_put(&trial.network);
            change_end(ok ? WIFI_CHANGE_STORED : WIFI_CHANGE_WENT_BACK,
                       ok ? 0 : WIFI_CHANGE_WHY_FLASH);
        } else if (same) {
            change_end(WIFI_CHANGE_KEPT, 0); // cut off just after it was stored
        } else {
            printf("[wifi] restarted while trying a new network: back to the old one\n");
            change_end(WIFI_CHANGE_WENT_BACK, WIFI_CHANGE_WHY_RESTARTED);
        }
        change_wipe(&stored, sizeof stored);
    }
    change_wipe(&trial, sizeof trial);
}

void wifi_change_request(const uint8_t *payload, size_t length, bool busy, uint32_t now_ms)
{
    wifi_trial_t trial;
    bool         valid = change_read(payload, length, &trial);
    if (change_state != CHANGE_IDLE) {
        // The one under way goes on, and is what's reported.
        change_wipe(&trial, sizeof trial);
        return;
    }
    change_any = true;
    memcpy(change_last.id, trial.id, sizeof change_last.id);
    change_last.state = WIFI_CHANGE_REFUSED;
    change_last.why   = 0;
    if (!valid) {
        change_last.why = WIFI_CHANGE_WHY_INVALID;
    } else if (busy) {
        change_last.why = WIFI_CHANGE_WHY_BUSY;
    } else if (!storage_set(WIFI_TRIAL_TAG, &trial, sizeof trial)) {
        change_last.why = WIFI_CHANGE_WHY_FLASH;
    } else {
        change_last.state = trial.test ? WIFI_CHANGE_TRYING : WIFI_CHANGE_STORED;
        change_state      = CHANGE_ANSWERING;
        change_since_ms   = now_ms;
    }
    change_wipe(&trial, sizeof trial);
}

void wifi_change_service_reached(void)
{
    change_reached = change_state == CHANGE_TRYING;
}

wifi_change_step_t wifi_change_next(uint32_t now_ms, int status, bool address_enough)
{
    if (change_state == CHANGE_IDLE) {
        return WIFI_CHANGE_NOTHING;
    }
    if (change_state == CHANGE_ANSWERING) {
        if (now_ms - change_since_ms < WIFI_CHANGE_ANSWER_MS) {
            return WIFI_CHANGE_NOTHING;
        }
        if (change_last.state == WIFI_CHANGE_STORED) {
            bool ok = change_store();
            change_end(ok ? WIFI_CHANGE_STORED : WIFI_CHANGE_WENT_BACK,
                       ok ? 0 : WIFI_CHANGE_WHY_FLASH);
            return ok ? WIFI_CHANGE_JOIN : WIFI_CHANGE_NOTHING;
        }
        change_state    = CHANGE_TRYING;
        change_since_ms = now_ms;
        change_up       = false;
        change_reached  = false;
        change_best     = LINK_JOINING;
        return WIFI_CHANGE_TRY;
    }

    if (status == LINK_UP && !change_up) {
        change_up_ms = now_ms;
    }
    change_up = status == LINK_UP;
    if (status >= LINK_NOIP && status > change_best) {
        change_best = (int8_t)status;
    } else if (status < 0 && change_best < LINK_NOIP) {
        change_best = (int8_t)status; // the last failure says most, until it has joined
    }
    if (change_reached ||
        (change_up && address_enough && now_ms - change_up_ms >= WIFI_CHANGE_STEADY_MS)) {
        if (change_store()) {
            printf("[wifi] the new network works: kept\n");
            change_end(WIFI_CHANGE_KEPT, 0);
            return WIFI_CHANGE_KEEP;
        }
        change_end(WIFI_CHANGE_WENT_BACK, WIFI_CHANGE_WHY_FLASH);
        return WIFI_CHANGE_GO_BACK;
    }
    if (now_ms - change_since_ms >= WIFI_CHANGE_TRY_MS) {
        printf("[wifi] the new network doesn't work (%d): back to the old one\n", change_best);
        change_end(WIFI_CHANGE_WENT_BACK, change_best);
        return WIFI_CHANGE_GO_BACK;
    }
    return WIFI_CHANGE_NOTHING;
}

bool wifi_change_trying(void)
{
    return change_state == CHANGE_TRYING;
}

bool wifi_change_network(wifi_network_t *network)
{
    if (change_state != CHANGE_TRYING) {
        return wifi_store_load(network);
    }
    wifi_trial_t trial;
    bool         ok = change_load(&trial);
    *network        = trial.network;
    change_wipe(&trial, sizeof trial);
    return ok;
}

void wifi_change_cancel(void)
{
    if (change_state != CHANGE_IDLE) {
        change_state = CHANGE_IDLE;
        storage_delete(WIFI_TRIAL_TAG);
    }
    if (change_any) {
        change_any = false;
        storage_delete(WIFI_RESULT_TAG);
    }
}

bool wifi_change_report(uint8_t out[WIFI_CHANGE_REPORT])
{
    if (change_any) {
        memcpy(out, &change_last, WIFI_CHANGE_REPORT);
    }
    return change_any;
}
