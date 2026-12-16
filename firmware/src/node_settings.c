/*
 * Node settings and actions. See node_settings.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "node_settings.h"

#include <stdio.h>

#include "btstack.h"
#include "btstack_tlv.h"
#include "hid_classic.h"
#include "hid_le.h"

// =============================================================================
// Constants
// =============================================================================

// "Roamba Max Devices" and "Roamba Status Light": present once changed.
#define NODE_SETTINGS_DEVICES_TAG                                                                  \
    (((uint32_t)'R' << 24) | ((uint32_t)'M' << 16) | ((uint32_t)'D' << 8) | 'V')
#define NODE_SETTINGS_LIGHT_TAG                                                                    \
    (((uint32_t)'R' << 24) | ((uint32_t)'S' << 16) | ((uint32_t)'L' << 8) | 'T')

// =============================================================================
// State
// =============================================================================

static bool     node_settings_loaded;
static uint8_t  node_settings_devices = NODE_SETTINGS_DEFAULT_DEVICES;
static bool     node_settings_light_on = true;
static uint32_t node_settings_identify_until_ms;
static bool     node_settings_identify_on;

// =============================================================================
// Helpers
// =============================================================================

static const btstack_tlv_t *node_settings_tlv(void **context)
{
    const btstack_tlv_t *tlv = NULL;
    btstack_tlv_get_instance(&tlv, context);
    return tlv;
}

// Read on first use (see node_settings.h). Until storage is set up the
// defaults are reported, and it's tried again next time.
static void node_settings_load(void)
{
    if (node_settings_loaded) {
        return;
    }
    void                *context = NULL;
    const btstack_tlv_t *tlv     = node_settings_tlv(&context);
    if (tlv == NULL) {
        return;
    }
    node_settings_loaded = true;
    uint8_t value        = 0;
    if (tlv->get_tag(context, NODE_SETTINGS_DEVICES_TAG, &value, 1) == 1 && value >= 1 &&
        value <= NODE_SETTINGS_MAX_DEVICES) {
        node_settings_devices = value;
    }
    if (tlv->get_tag(context, NODE_SETTINGS_LIGHT_TAG, &value, 1) == 1 && value <= 1) {
        node_settings_light_on = value == 1;
    }
}

static void node_settings_store(uint32_t tag, uint8_t value)
{
    void                *context = NULL;
    const btstack_tlv_t *tlv     = node_settings_tlv(&context);
    if (tlv != NULL) {
        tlv->store_tag(context, tag, &value, 1);
    }
}

// =============================================================================
// Public API
// =============================================================================

uint8_t node_settings_max_devices(void)
{
    node_settings_load();
    return node_settings_devices;
}

bool node_settings_set_max_devices(uint8_t count)
{
    if (count == 0 || count > NODE_SETTINGS_SPEC_MAX_DEVICES) {
        return false;
    }
    if (count > NODE_SETTINGS_MAX_DEVICES) {
        count = NODE_SETTINGS_MAX_DEVICES;
    }
    node_settings_load();
    if (count != node_settings_devices) {
        node_settings_devices = count;
        node_settings_store(NODE_SETTINGS_DEVICES_TAG, count);
        printf("[settings] at most %u device(s) at once\n", (unsigned)count);
    }
    return true;
}

bool node_settings_light(void)
{
    node_settings_load();
    return node_settings_light_on;
}

void node_settings_set_light(bool on)
{
    node_settings_load();
    if (on != node_settings_light_on) {
        node_settings_light_on = on;
        node_settings_store(NODE_SETTINGS_LIGHT_TAG, on ? 1 : 0);
        printf("[settings] status light %s\n", on ? "on" : "off");
    }
}

void node_settings_identify(uint8_t seconds)
{
    if (seconds == 0) {
        return;
    }
    if (seconds > NODE_SETTINGS_MAX_IDENTIFY_S) {
        seconds = NODE_SETTINGS_MAX_IDENTIFY_S;
    }
    node_settings_identify_on       = true;
    node_settings_identify_until_ms = btstack_run_loop_get_time_ms() + (uint32_t)seconds * 1000u;
}

bool node_settings_identifying(void)
{
    if (node_settings_identify_on &&
        (int32_t)(btstack_run_loop_get_time_ms() - node_settings_identify_until_ms) >= 0) {
        node_settings_identify_on = false;
    }
    return node_settings_identify_on;
}

bool node_settings_device_allowed(void)
{
    int in_use = hid_classic_link_count() + hid_le_link_count();
    return in_use < (int)node_settings_max_devices();
}
