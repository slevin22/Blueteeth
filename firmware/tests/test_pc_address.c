/*
 * Tests for pc_address.c: the radio's restarts while the PC node changes its
 * adapter's address, and Bluetooth switched off meanwhile. BTstack is a
 * stand-in (fake_btstack.h).
 */

#include "pc_address.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "btstack_tlv.h"
#include "fake_btstack.h"
#include "identity.h"
#include "radio.h"
#include "test_harness.h"

// BTstack's own loader, in here so the test sees which settings it would load.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Weverything"
#include "btstack_chipset_realtek.c"
#pragma GCC diagnostic pop

// =============================================================================
// Stand-ins
// =============================================================================

static const uint8_t SHARED[6] = {0x28, 0xCD, 0xC1, 0x00, 0x00, 0xB0};
static const char    STOCK[]   = "address_stock/rtl8761bu_config";

static bool test_radio_on; // the owner's switch
static int  test_power_on;
static int  test_power_off;

int hci_power_control(HCI_POWER_MODE mode)
{
    if (mode == HCI_POWER_ON) {
        test_power_on++;
    } else {
        test_power_off++;
    }
    return 0;
}

void hci_remove_event_handler(btstack_packet_callback_registration_t *handler)
{
    (void)handler;
}

bool radio_enabled(void)
{
    return test_radio_on;
}

void identity_address(uint8_t out[6])
{
    memcpy(out, SHARED, 6);
}


// The adapter's settings file, with no address in it.
static void write_stock(void)
{
    static const uint8_t config[] = {0x55, 0xAB, 0x23, 0x87, 0x04, 0x00, 0x10, 0x00, 0x01, 0x00};
    FILE                *file     = fopen(STOCK, "wb");
    CHECK(file != NULL && fwrite(config, 1, sizeof config, file) == sizeof config);
    if (file != NULL) {
        fclose(file);
    }
}

// The radio has started with its own address, not the shared one: the change
// is under way, its command about to be sent.
static void start_changing(void)
{
    static bool started;
    test_radio_on = false;
    if (!started) {
        started = true;
        write_stock();
        pc_address_set_paths(STOCK, ".");
        pc_address_init();
    }
    fake_radio_state(HCI_STATE_OFF);
    fake_reset(); // it starts once: the adapter's own address is kept
    test_radio_on  = true;
    test_power_on  = 0;
    test_power_off = 0;
    pc_address_recheck();
}

// The settings BTstack loads at the radio's next start, or 0 if it can't.
static size_t loaded_settings(uint8_t *out, size_t size)
{
    btstack_chipset_realtek_instance()->init(NULL);
    FILE *file = fopen(config_file_path, "rb");
    if (file == NULL) {
        return 0;
    }
    size_t length = fread(out, 1, size, file);
    fclose(file);
    return length;
}

// =============================================================================
// Tests
// =============================================================================

static void changing_the_address_restarts_the_radio(void)
{
    start_changing();
    fake_pass(400);
    CHECK(test_power_off == 1 && test_power_on == 0);
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(1000);
    CHECK(test_power_on == 1);
}

// A newer BTstack ignored the changed settings: the node kept the adapter's own address for good.
static void the_radio_starts_again_with_the_shared_address_in_its_settings(void)
{
    static const uint8_t entry[] = {0x30, 0x00, 0x06, 0xB0, 0x00, 0x00, 0xC1, 0xCD, 0x28};
    uint8_t              settings[64];
    btstack_chipset_realtek_set_product_id(0x8771);
    btstack_chipset_realtek_set_config_folder_path("address_stock");
    CHECK(loaded_settings(settings, sizeof settings) == 10);
    start_changing();
    fake_pass(400);
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(1000);
    CHECK(loaded_settings(settings, sizeof settings) == 10 + sizeof entry);
    CHECK(memcmp(&settings[10], entry, sizeof entry) == 0);
}

static void switched_off_during_the_restart_the_radio_stays_off(void)
{
    start_changing();
    fake_pass(400);
    test_radio_on = false;
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(5000);
    CHECK(test_power_on == 0);
}

static void switched_off_before_the_restart_the_radio_stays_off(void)
{
    start_changing();
    test_radio_on = false;
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(5000);
    CHECK(test_power_on == 0 && test_power_off == 0);

    // Switched on again: the change is made after all.
    test_radio_on = true;
    fake_radio_state(HCI_STATE_WORKING);
    fake_pass(400);
    CHECK(test_power_off == 1);
    fake_radio_state(HCI_STATE_OFF);
    fake_pass(1000);
    CHECK(test_power_on == 1);
}

int main(void)
{
    RUN_TEST(changing_the_address_restarts_the_radio);
    RUN_TEST(the_radio_starts_again_with_the_shared_address_in_its_settings);
    RUN_TEST(switched_off_during_the_restart_the_radio_stays_off);
    RUN_TEST(switched_off_before_the_restart_the_radio_stays_off);
    return test_harness_summary();
}
