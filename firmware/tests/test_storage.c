/*
 * Unit tests for storage (the tags in BTstack's store) and wifi_store (the
 * Wi-Fi network in one of them), on fake_btstack's store in memory.
 */

#include <string.h>

#include "btstack_tlv.h"
#include "fake_btstack.h"
#include "storage.h"
#include "test_harness.h"
#include "wifi_store.h"

enum { TAG = 0x54455354, OTHER_TAG = 0x4f544852, WIFI_TAG = 0x52574946 /* "RWIF" */ };

static void before_the_store_is_set_up(void)
{
    btstack_tlv_set_instance(NULL, NULL);
    uint8_t value = 7;
    CHECK(!storage_ready());
    CHECK(!storage_set(TAG, &value, 1));
    CHECK(storage_get(TAG, &value, 1) == 0 && value == 7);
    storage_delete(TAG); // does nothing, and doesn't crash
    CHECK(!wifi_store_save("Home", "12345678"));
}

static void tags_are_kept_apart(void)
{
    fake_reset();
    uint8_t out[4] = {0};
    CHECK(storage_ready());
    CHECK(storage_get(TAG, out, sizeof out) == 0);
    CHECK(storage_set(TAG, "abc", 3) && storage_set(OTHER_TAG, "z", 1));
    CHECK(storage_get(TAG, out, sizeof out) == 3 && memcmp(out, "abc", 3) == 0);
    CHECK(storage_get(TAG, out, 2) == 2); // no more than there is room for
    CHECK(storage_set(TAG, "de", 2) && storage_get(TAG, out, sizeof out) == 2 && out[0] == 'd');
    storage_delete(TAG);
    CHECK(storage_get(TAG, out, sizeof out) == 0);
    CHECK(storage_get(OTHER_TAG, out, sizeof out) == 1 && out[0] == 'z');
}

static void a_network_is_kept(void)
{
    fake_reset();
    char ssid[WIFI_MAX_SSID + 2];
    char password[WIFI_MAX_PASSWORD + 2];
    memset(ssid, 's', sizeof ssid);
    memset(password, 'p', sizeof password);
    ssid[WIFI_MAX_SSID + 1]         = '\0';
    password[WIFI_MAX_PASSWORD + 1] = '\0';

    wifi_network_t network;
    CHECK(!wifi_store_load(&network));
    CHECK(!wifi_store_save("", "12345678"));
    CHECK(!wifi_store_save("Home", "1234567"));
    CHECK(!wifi_store_save(ssid, "12345678"));
    CHECK(!wifi_store_save("Home", password));
    CHECK(!wifi_store_load(&network));

    CHECK(wifi_store_save(&ssid[1], &password[1])); // the longest of both
    CHECK(wifi_store_load(&network));
    CHECK(network.ssid_length == WIFI_MAX_SSID && network.password_length == WIFI_MAX_PASSWORD);
    CHECK(memcmp(network.ssid, ssid, WIFI_MAX_SSID) == 0);
    CHECK(memcmp(network.password, password, WIFI_MAX_PASSWORD) == 0);

    CHECK(wifi_store_save("Open", "")); // replaces it
    CHECK(wifi_store_load(&network) && network.ssid_length == 4 && network.password_length == 0);

    // The layout nodes have stored before: two lengths, 32 bytes, 63 bytes.
    uint8_t record[97] = {0};
    CHECK(sizeof(wifi_network_t) == sizeof record);
    CHECK(storage_get(WIFI_TAG, record, sizeof record) == (int)sizeof record);
    CHECK(record[0] == 4 && record[1] == 0 && memcmp(&record[2], "Open", 5) == 0);

    record[0] = WIFI_MAX_SSID + 1; // a record that makes no sense isn't used
    CHECK(storage_set(WIFI_TAG, record, sizeof record) && !wifi_store_load(&network));
    record[0] = 4;
    CHECK(storage_set(WIFI_TAG, record, sizeof record - 1) && !wifi_store_load(&network));

    CHECK(wifi_store_save("Home", "12345678"));
    wifi_store_forget();
    CHECK(!wifi_store_load(&network));
}

int main(void)
{
    RUN_TEST(before_the_store_is_set_up);
    RUN_TEST(tags_are_kept_apart);
    RUN_TEST(a_network_is_kept);
    return test_harness_summary();
}
