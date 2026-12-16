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
