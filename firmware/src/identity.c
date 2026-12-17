/*
 * Node identity: shared address and LE root keys. See identity.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "identity.h"
#include "radio.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "btstack_tlv.h"
#include "pico/cyw43_arch.h"

// =============================================================================
// Constants
// =============================================================================

// Same packing as the private BTSTACK_TAG32 in BTstack src/ble/sm.c.
#define IDENTITY_TAG32(a, b, c, d)                                                                 \
    (((uint32_t)(a) << 24) | ((uint32_t)(b) << 16) | ((uint32_t)(c) << 8) | (uint32_t)(d))

// The Security Manager's TLV tags for its root keys (BTstack src/ble/sm.c).
// At HCI_STATE_WORKING it loads ER/IR from these, or generates and stores
// random ones; sm_set_er/sm_set_ir are ignored whenever a TLV exists.
#define IDENTITY_TAG_SM_ER IDENTITY_TAG32('S', 'M', 'E', 'R')
#define IDENTITY_TAG_SM_IR IDENTITY_TAG32('S', 'M', 'I', 'R')

// Our tag for the shared public address ("Bluetooth Roam ADdress"; flash TLV tag, kept byte-for-byte across renames).
#define IDENTITY_TAG_ADDRESS IDENTITY_TAG32('B', 'R', 'A', 'D')

// =============================================================================
// Helpers
// =============================================================================

static bool identity_get_tag(uint32_t tag, uint8_t *buffer, uint32_t size)
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv == NULL) {
        return false;
    }
    return tlv->get_tag(context, tag, buffer, size) == (int)size;
}

static bool identity_store_tag(uint32_t tag, const uint8_t *data, uint32_t size)
{
    const btstack_tlv_t *tlv     = NULL;
    void                *context = NULL;
    btstack_tlv_get_instance(&tlv, &context);
    if (tlv == NULL) {
        return false;
    }
    return tlv->store_tag(context, tag, data, size) == 0;
}

static bool identity_stored_address(bd_addr_t out)
{
    return identity_get_tag(IDENTITY_TAG_ADDRESS, out, BD_ADDR_LEN);
}


// =============================================================================
// Public API
// =============================================================================

// The address the SDK gives the radio: Wi-Fi MAC + 1, from the CYW43 OTP
// (pico_cyw43_driver/btstack_hci_transport_cyw43.c).
void identity_factory_address(uint8_t out[BOND_TEXT_ADDRESS_LEN])
{
    cyw43_hal_get_mac(0, out);
    out[BD_ADDR_LEN - 1]++;
}

bool identity_imported(void)
{
    bd_addr_t stored;
    return identity_stored_address(stored);
}

void identity_address(uint8_t out[BOND_TEXT_ADDRESS_LEN])
{
    if (!identity_stored_address(out)) {
        identity_factory_address(out);
    }
}

bool identity_keys_ready(void)
{
    uint8_t key[BOND_TEXT_KEY_LEN];
    bool    ready = identity_get_tag(IDENTITY_TAG_SM_IR, key, BOND_TEXT_KEY_LEN) &&
                 identity_get_tag(IDENTITY_TAG_SM_ER, key, BOND_TEXT_KEY_LEN);
    memset(key, 0, sizeof key);
    return ready;
}

bool identity_current(bond_identity_t *out)
{
    identity_address(out->address);
    bool ok = identity_get_tag(IDENTITY_TAG_SM_IR, out->ir, BOND_TEXT_KEY_LEN) &&
              identity_get_tag(IDENTITY_TAG_SM_ER, out->er, BOND_TEXT_KEY_LEN);
    if (!ok) {
        memset(out, 0, sizeof *out);
    }
    return ok;
}

void identity_power_on(void)
{
    // hci_power_control() opens the CYW43 transport, whose open() calls
    // hci_set_bd_addr(factory address). Setting ours straight afterwards
    // replaces it before the HCI init sequence sends the vendor
    // "write BD_ADDR" command, which happens later on the run loop.
    hci_power_control(HCI_POWER_ON);
#if BLUETEETH_TX_POWER
    // The radio has started but sends nothing until the run loop sends
    // the HCI init sequence: when ESP-IDF wants its power set.
    radio_tx_power_apply(true);
#endif

    bd_addr_t shared;
    if (identity_stored_address(shared)) {
        hci_set_bd_addr(shared);
    }
}

bool identity_export(bond_identity_t *out)
{
    gap_local_bd_addr(out->address);
    bool ok = identity_get_tag(IDENTITY_TAG_SM_IR, out->ir, BOND_TEXT_KEY_LEN) &&
              identity_get_tag(IDENTITY_TAG_SM_ER, out->er, BOND_TEXT_KEY_LEN);
    if (!ok) {
        memset(out, 0, sizeof *out);
    }
    return ok;
}

bool identity_import(const bond_identity_t *identity)
{
    return identity_store_tag(IDENTITY_TAG_SM_IR, identity->ir, BOND_TEXT_KEY_LEN) &&
           identity_store_tag(IDENTITY_TAG_SM_ER, identity->er, BOND_TEXT_KEY_LEN) &&
           identity_store_tag(IDENTITY_TAG_ADDRESS, identity->address, BD_ADDR_LEN);
}

void identity_print_status(void)
{
    bd_addr_t active;
    bd_addr_t factory;
    bd_addr_t stored;
    gap_local_bd_addr(active);
    identity_factory_address(factory);

    printf("[id] active address  %s\n", bd_addr_to_str(active));
    printf("[id] factory address %s\n", bd_addr_to_str(factory));
    if (identity_stored_address(stored)) {
        printf("[id] shared address  %s (imported)\n", bd_addr_to_str(stored));
    } else {
        printf("[id] shared address  none imported; using the factory address\n");
    }
}
