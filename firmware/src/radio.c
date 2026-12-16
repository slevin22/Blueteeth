/*
 * Bluetooth on or off for this node (radio.h).
 */
#include "radio.h"

#include <stdio.h>

#include "btstack.h"
#include "btstack_tlv.h"
#include "identity.h"

// "Roamba Radio Off": present (1) while Bluetooth is switched off.
#define RADIO_OFF_TAG (((uint32_t)'R' << 24) | ((uint32_t)'R' << 16) | ((uint32_t)'O' << 8) | 'F')

static bool radio_on = true;
static int  radio_start_read = -99; // get_tag result at start, for the boot report
static int  radio_start_value = -1;

static const btstack_tlv_t *radio_tlv(void **context)
{
    const btstack_tlv_t *tlv = NULL;
    btstack_tlv_get_instance(&tlv, context);
    return tlv;
}

// Read on first use: the service's SYNC can be answered before radio_start()
// runs, and must report the stored setting, not the default.
static bool radio_loaded;
static bool radio_started; // radio_start() has run: power changes may go to the chip

static void radio_load(void)
{
    if (radio_loaded) {
        return;
    }
    void                *context = NULL;
    const btstack_tlv_t *tlv     = radio_tlv(&context);
    uint8_t              off     = 0;
    if (tlv == NULL) {
        radio_start_read = -98; // storage not set up yet: try again next time
        return;
    }
    radio_loaded = true;
    radio_start_read  = tlv->get_tag(context, RADIO_OFF_TAG, &off, 1);
    radio_start_value = off;
    radio_on          = !(radio_start_read == 1 && off == 1);
}

void radio_start(void)
{
    radio_started = true;
    radio_load();
    if (!radio_on) {
        printf("[radio] Bluetooth is switched off for this node (Nodes page)\n");
        return;
    }
    identity_power_on();
}

bool radio_set_enabled(bool enabled)
{
    radio_load();
    if (enabled == radio_on) {
        return false;
    }
    radio_on                     = enabled;
    void                *context = NULL;
    const btstack_tlv_t *tlv     = radio_tlv(&context);
    if (tlv != NULL) {
        if (enabled) {
            tlv->delete_tag(context, RADIO_OFF_TAG);
        } else {
            uint8_t off = 1;
            tlv->store_tag(context, RADIO_OFF_TAG, &off, 1);
        }
    }
    if (!radio_started) {
        // radio_start() will apply it; until then the chip stays as it is.
    } else if (enabled) {
        identity_power_on();
    } else {
        hci_power_control(HCI_POWER_OFF);
    }
    printf("[radio] Bluetooth %s\n", enabled ? "on" : "off");
    return true;
}

void radio_start_report(int *read, int *value)
{
    *read  = radio_start_read;
    *value = radio_start_value;
}

bool radio_enabled(void)
{
    radio_load();
    return radio_on;
}

// =============================================================================
// Restarting Bluetooth (a new identity)
// =============================================================================

// Power off, wait for the stack to report it's off, then power on from a
// timer (not inside the state event, which hci_power_control may still be
// emitting).
static bool                                   radio_restarting;
static bool                                   radio_restart_registered;
static btstack_packet_callback_registration_t radio_restart_events;
static btstack_timer_source_t                 radio_restart_timer;

static void radio_on_restart_timer(btstack_timer_source_t *timer)
{
    (void)timer;
    if (!radio_restarting) {
        return;
    }
    radio_restarting = false;
    if (radio_on) {
        identity_power_on();
        printf("[radio] Bluetooth restarted\n");
    }
}

static void radio_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (!radio_restarting || packet_type != HCI_EVENT_PACKET ||
        hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE ||
        btstack_event_state_get_state(packet) != HCI_STATE_OFF) {
        return;
    }
    btstack_run_loop_set_timer_handler(&radio_restart_timer, &radio_on_restart_timer);
    btstack_run_loop_set_timer(&radio_restart_timer, 0);
    btstack_run_loop_add_timer(&radio_restart_timer);
}

bool radio_restart(void)
{
    radio_load();
    if (!radio_started || !radio_on) {
        return false;
    }
    if (!radio_restart_registered) {
        radio_restart_registered     = true;
        radio_restart_events.callback = &radio_on_event;
        hci_add_event_handler(&radio_restart_events);
    }
    if (radio_restarting) {
        return true; // already on its way: the power-on reads the newest identity
    }
    radio_restarting = true;
    printf("[radio] restarting Bluetooth for a new identity\n");
    if (hci_get_state() == HCI_STATE_OFF) {
        // Already off (e.g. it failed to start): just power on.
        btstack_run_loop_set_timer_handler(&radio_restart_timer, &radio_on_restart_timer);
        btstack_run_loop_set_timer(&radio_restart_timer, 0);
        btstack_run_loop_add_timer(&radio_restart_timer);
    } else {
        hci_power_control(HCI_POWER_OFF);
    }
    return true;
}
