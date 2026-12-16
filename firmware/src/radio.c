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

static const btstack_tlv_t *radio_tlv(void **context)
{
    const btstack_tlv_t *tlv = NULL;
    btstack_tlv_get_instance(&tlv, context);
    return tlv;
}

void radio_start(void)
{
    void                *context = NULL;
    const btstack_tlv_t *tlv     = radio_tlv(&context);
    uint8_t              off     = 0;
    if (tlv != NULL && tlv->get_tag(context, RADIO_OFF_TAG, &off, 1) == 1 && off == 1) {
        radio_on = false;
        printf("[radio] Bluetooth is switched off for this node (Nodes page)\n");
        return;
    }
    identity_power_on();
}

bool radio_set_enabled(bool enabled)
{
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
    if (enabled) {
        identity_power_on();
    } else {
        hci_power_control(HCI_POWER_OFF);
    }
    printf("[radio] Bluetooth %s\n", enabled ? "on" : "off");
    return true;
}

bool radio_enabled(void)
{
    return radio_on;
}
