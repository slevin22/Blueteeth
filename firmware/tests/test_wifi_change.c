/*
 * Unit tests for wifi_change (a Wi-Fi network changed from the window), on
 * fake_btstack's store in memory. A restart is wifi_change_init() again.
 */

#include <string.h>

#include "fake_btstack.h"
#include "storage.h"
#include "test_harness.h"
#include "wifi_change.h"

enum { JOINING = 1, NO_ADDRESS = 2, UP = 3, NOT_FOUND = -2, BAD_PASSWORD = -3 };

static void ask(uint8_t id, bool test, const char *ssid, const char *password, bool busy)
{
    uint8_t p[120] = {id, 0, 0, 0, test ? 1 : 0};
    size_t  n      = 5;
    p[n++]         = (uint8_t)strlen(ssid);
    memcpy(&p[n], ssid, strlen(ssid));
    n += strlen(ssid);
    p[n++] = (uint8_t)strlen(password);
    memcpy(&p[n], password, strlen(password));
    n += strlen(password);
    wifi_change_request(p, n, busy, 0);
}

static bool reports(uint8_t id, uint8_t state, int8_t why)
{
    uint8_t out[WIFI_CHANGE_REPORT];
    return wifi_change_report(out) && out[0] == id && out[4] == state && (int8_t)out[5] == why;
}

static bool joins(const char *ssid)
{
    wifi_network_t network;
    return wifi_change_network(&network) && network.ssid_length == strlen(ssid) &&
           memcmp(network.ssid, ssid, strlen(ssid)) == 0;
}

static bool stored(const char *ssid)
{
    wifi_network_t network;
    return wifi_store_load(&network) && network.ssid_length == strlen(ssid) &&
           memcmp(network.ssid, ssid, strlen(ssid)) == 0;
}

static void on_old(void)
{
    fake_reset();
    wifi_change_init();
    wifi_change_cancel();
    CHECK(wifi_store_save("Old", "12345678"));
}

static void kept_once_a_server_is_reached(void)
{
    on_old();
    uint8_t out[WIFI_CHANGE_REPORT];
    CHECK(!wifi_change_report(out));
    ask(7, true, "New", "abcdefgh", false);
    CHECK(reports(7, WIFI_CHANGE_TRYING, 0));
    wifi_change_service_reached(); // still over the old network: proves nothing
    CHECK(wifi_change_next(499, UP, false) == WIFI_CHANGE_NOTHING && joins("Old"));
    CHECK(wifi_change_next(500, UP, false) == WIFI_CHANGE_TRY);
    CHECK(wifi_change_trying() && joins("New") && stored("Old"));
    CHECK(wifi_change_next(9000, UP, false) == WIFI_CHANGE_NOTHING);
    CHECK(wifi_change_next(20000, UP, false) == WIFI_CHANGE_NOTHING); // an address isn't enough
    wifi_change_service_reached();
    CHECK(wifi_change_next(21000, UP, false) == WIFI_CHANGE_KEEP);
    CHECK(stored("New") && !wifi_change_trying() && reports(7, WIFI_CHANGE_KEPT, 0));
    wifi_change_init();
    CHECK(stored("New") && reports(7, WIFI_CHANGE_KEPT, 0));
}

static void goes_back_and_says_why(void)
{
    static const struct {
        int    status[3];
        int8_t why;
    } CASES[] = {
        {{JOINING, BAD_PASSWORD, JOINING}, BAD_PASSWORD},
        {{NOT_FOUND, JOINING, NOT_FOUND}, NOT_FOUND},
        {{JOINING, NO_ADDRESS, BAD_PASSWORD}, NO_ADDRESS},
        {{NO_ADDRESS, UP, NOT_FOUND}, UP}, // joined, but no server
        {{JOINING, JOINING, JOINING}, JOINING},
    };
    for (size_t i = 0; i < sizeof CASES / sizeof CASES[0]; i++) {
        on_old();
        ask(1, true, "New", "abcdefgh", false);
        CHECK(wifi_change_next(500, UP, false) == WIFI_CHANGE_TRY);
        for (int s = 0; s < 3; s++) {
            CHECK(wifi_change_next(1500 + 1000 * (uint32_t)s, CASES[i].status[s], false) ==
                  WIFI_CHANGE_NOTHING);
        }
        CHECK(wifi_change_next(500 + WIFI_CHANGE_TRY_MS, JOINING, false) == WIFI_CHANGE_GO_BACK);
        CHECK(stored("Old") && joins("Old") && reports(1, WIFI_CHANGE_WENT_BACK, CASES[i].why));
    }
}

static void a_restart_goes_back(void)
{
    on_old();
    ask(3, true, "New", "abcdefgh", false);
    CHECK(wifi_change_next(500, UP, false) == WIFI_CHANGE_TRY);
    wifi_change_init();
    CHECK(joins("Old") && stored("Old"));
    CHECK(reports(3, WIFI_CHANGE_WENT_BACK, WIFI_CHANGE_WHY_RESTARTED));
    CHECK(wifi_change_next(99999, UP, true) == WIFI_CHANGE_NOTHING);

    // One asked for without a test is carried out all the same.
    ask(4, false, "New", "abcdefgh", false);
    wifi_change_init();
    CHECK(stored("New") && reports(4, WIFI_CHANGE_STORED, 0));
}

static void an_address_is_enough_on_usb(void)
{
    on_old();
    ask(1, true, "New", "abcdefgh", false);
    CHECK(wifi_change_next(500, UP, true) == WIFI_CHANGE_TRY);
    CHECK(wifi_change_next(5000, UP, true) == WIFI_CHANGE_NOTHING);
    CHECK(wifi_change_next(6000, NO_ADDRESS, true) == WIFI_CHANGE_NOTHING); // lost it again
    CHECK(wifi_change_next(7000, UP, true) == WIFI_CHANGE_NOTHING);
    CHECK(wifi_change_next(10000, UP, true) == WIFI_CHANGE_KEEP);
    CHECK(stored("New"));
}

static void without_a_test_it_is_stored(void)
{
    on_old();
    ask(5, false, "New", "", false);
    CHECK(reports(5, WIFI_CHANGE_STORED, 0) && stored("Old"));
    CHECK(wifi_change_next(500, UP, false) == WIFI_CHANGE_JOIN);
    CHECK(stored("New") && joins("New") && !wifi_change_trying());
}

static void what_makes_no_sense_changes_nothing(void)
{
    on_old();
    ask(1, true, "New", "abcdefgh", true);
    CHECK(reports(1, WIFI_CHANGE_REFUSED, WIFI_CHANGE_WHY_BUSY));
    ask(2, true, "New", "short", false);
    CHECK(reports(2, WIFI_CHANGE_REFUSED, WIFI_CHANGE_WHY_INVALID));
    ask(3, true, "", "abcdefgh", false);
    CHECK(reports(3, WIFI_CHANGE_REFUSED, WIFI_CHANGE_WHY_INVALID));
    static const uint8_t CUT[]  = {9, 0, 0, 0, 1, 3, 'N', 'e'};
    static const uint8_t LONG[] = {9, 0, 0, 0, 1, 1, 'N', 0, 0};
    wifi_change_request(CUT, sizeof CUT, false, 0);
    CHECK(reports(9, WIFI_CHANGE_REFUSED, WIFI_CHANGE_WHY_INVALID));
    wifi_change_request(LONG, sizeof LONG, false, 0);
    wifi_change_request(CUT, 3, false, 0);
    CHECK(wifi_change_next(99999, UP, true) == WIFI_CHANGE_NOTHING && stored("Old"));

    // A second one doesn't disturb the first; one by hand ends it.
    ask(4, true, "New", "abcdefgh", false);
    ask(5, true, "Other", "abcdefgh", false);
    CHECK(reports(4, WIFI_CHANGE_TRYING, 0));
    CHECK(wifi_change_next(500, UP, false) == WIFI_CHANGE_TRY && joins("New"));
    wifi_change_cancel();
    CHECK(joins("Old") && wifi_change_next(99999, UP, true) == WIFI_CHANGE_NOTHING);
}

int main(void)
{
    RUN_TEST(kept_once_a_server_is_reached);
    RUN_TEST(goes_back_and_says_why);
    RUN_TEST(a_restart_goes_back);
    RUN_TEST(an_address_is_enough_on_usb);
    RUN_TEST(without_a_test_it_is_stored);
    RUN_TEST(what_makes_no_sense_changes_nothing);
    return test_harness_summary();
}
