// bt_steps.c: what a capture may send, and above all what it may not.
#include <stdbool.h>
#include <string.h>

#include "bt_steps.h"
#include "test_harness.h"

enum { SECRET = 0xEE };

static bool has_secret(const uint8_t *bytes, size_t length)
{
    return memchr(bytes, SECRET, length) != NULL;
}

int main(void)
{
    // A connection request and a page timeout.
    const uint8_t request[12] = {0x04, 10, 1, 2, 3, 4, 5, 6, 0x08, 0x25, 0x00, 1};
    CHECK(bt_steps_event(request, sizeof request) == 12);
    const uint8_t failed[13] = {0x03, 11, 0x04, 0, 0, 1, 2, 3, 4, 5, 6, 1, 0};
    CHECK(bt_steps_event(failed, sizeof failed) == 13);

    // Keys come after the address or the handle.
    uint8_t key[64];
    memset(key, SECRET, sizeof key);
    const uint8_t address[6] = {1, 2, 3, 4, 5, 6};
    memcpy(&key[2], address, 6);
    key[0] = 0x18; // link key notification
    key[1] = 23;
    CHECK(bt_steps_event(key, 25) == 8 && !has_secret(key, 8));
    key[0] = 0x33; // the number of a user confirmation
    CHECK(bt_steps_event(key, 12) == 8);
    memcpy(&key[3], address, 6);
    key[0] = 0x0B, key[1] = 0x04, key[2] = 22; // link key reply
    CHECK(bt_steps_command(key, 25) == 9 && !has_secret(key, 9));
    key[0] = 0x19, key[1] = 0x20, key[3] = 0x40, key[4] = 0; // LE enable encryption
    CHECK(bt_steps_command(key, 31) == 5 && !has_secret(key, 5));
    key[0] = 0x1A; // LE long term key reply
    CHECK(bt_steps_command(key, 21) == 5);
    key[0] = 0x3E, key[1] = 13, key[2] = 0x05; // LE long term key request
    CHECK(bt_steps_event(key, 15) == 5);

    // Not in the list: adverts, names, PINs, passkeys, and whatever else carries keys.
    const uint8_t nothing[][3] = {{0x3E, 12, 0x02}, {0x3E, 12, 0x0D}, {0x07, 255, 0}, {0x3B, 10, 1},
                                  {0x15, 23, 1},    {0x3E, 66, 0x08}, {0x3E, 33, 0x09}};
    for (size_t i = 0; i < sizeof nothing / sizeof nothing[0]; i++) {
        memset(key, SECRET, sizeof key);
        memcpy(key, nothing[i], 3);
        CHECK(bt_steps_event(key, sizeof key) == 0);
    }
    const uint16_t commands[] = {0x040D, 0x042E, 0x0430, 0x0C11, 0x0C13, 0x2017, 0x2027};
    for (size_t i = 0; i < sizeof commands / sizeof commands[0]; i++) {
        key[0] = (uint8_t)commands[i], key[1] = (uint8_t)(commands[i] >> 8);
        CHECK(bt_steps_command(key, sizeof key) == 0);
    }

    // An answer only if it refuses one of the commands in the list; never what it returns.
    uint8_t status[6] = {0x0F, 4, 0x0C, 1, 0x09, 0x04};
    CHECK(bt_steps_event(status, sizeof status) == 6);
    status[2] = 0;
    CHECK(bt_steps_event(status, sizeof status) == 0);
    memset(key, SECRET, sizeof key);
    key[0] = 0x0E, key[3] = 0x17, key[4] = 0x20;
    CHECK(bt_steps_event(key, sizeof key) == 0);
    key[3] = 0x0B, key[4] = 0x04;
    CHECK(bt_steps_event(key, sizeof key) == 6);

    // The opening of the HID control channel; input isn't one.
    uint8_t acl[64] = {0x40, 0x20, 12, 0, 8, 0, 1, 0, 0x02, 1, 4, 0, 0x11, 0, 0x40, 0};
    uint8_t step[BT_STEPS_MAX];
    CHECK(bt_steps_signal(acl, 16, step) == 10);
    CHECK(step[0] == 0x40 && step[1] == 0 && step[2] == 0x02 && step[6] == 0x11);
    acl[6] = 0x41;
    CHECK(bt_steps_signal(acl, sizeof acl, step) == 0);
    acl[6] = 1, acl[1] = 0x10; // a later piece of a longer packet
    CHECK(bt_steps_signal(acl, sizeof acl, step) == 0);

    // Cut short, it's still only read as far as it goes.
    for (size_t length = 0; length < sizeof failed; length++) {
        CHECK(bt_steps_event(failed, length) <= length);
        CHECK(bt_steps_command(failed, length) <= length);
        CHECK(bt_steps_signal(failed, length, step) == 0);
    }
    return test_harness_summary();
}
