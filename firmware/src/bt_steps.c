// Which Bluetooth packets are steps of a connection. See bt_steps.h.

// =============================================================================
// Includes
// =============================================================================

#include "bt_steps.h"

#include <stdbool.h>
#include <string.h>

// =============================================================================
// Constants (Core 5.3, Vol 4, Part E, 7)
// =============================================================================

typedef struct {
    uint16_t code;
    uint8_t  keep; // bytes, header included
} bt_steps_rule_t;

static const bt_steps_rule_t BT_STEPS_EVENTS[] = {
    {0x03, 13}, // connection complete
    {0x04, 12}, // connection request
    {0x05, 6},  // disconnection complete
    {0x06, 5},  // authentication complete
    {0x08, 6},  // encryption change
    {0x12, 10}, // role change
    {0x14, 8},  // mode change
    {0x16, 8},  // PIN code request
    {0x17, 8},  // link key request
    {0x18, 8},  // link key notification: the address only, the KEY comes after it
    {0x31, 8},  // IO capability request
    {0x32, 11}, // IO capability response
    {0x33, 8},  // user confirmation request: not the number
    {0x36, 9},  // simple pairing complete
    {0x59, 7},  // encryption change, version 2
};

// LE meta event: subevent.
static const bt_steps_rule_t BT_STEPS_LE_EVENTS[] = {
    {0x01, 21}, // connection complete
    {0x03, 12}, // connection update complete
    {0x05, 5},  // long term key request: the handle only
    {0x0A, 24}, // enhanced connection complete
    {0x29, 24}, // enhanced connection complete, version 2
};

static const bt_steps_rule_t BT_STEPS_COMMANDS[] = {
    {0x0405, 16}, // create connection
    {0x0406, 6},  // disconnect
    {0x0408, 9},  // create connection cancel
    {0x0409, 10}, // accept connection request
    {0x040A, 10}, // reject connection request
    {0x040B, 9},  // link key reply: the address only, the KEY comes after it
    {0x040C, 9},  // link key negative reply
    {0x0411, 5},  // authentication requested
    {0x0413, 6},  // set connection encryption
    {0x080B, 10}, // switch role
    {0x0C1A, 4},  // write scan enable: whether devices can call
    {0x200D, 24}, // LE create connection
    {0x200E, 3},  // LE create connection cancel
    {0x2019, 5},  // LE enable encryption: the handle only, the KEY comes after it
    {0x201A, 5},  // LE long term key reply: the handle only, the KEY comes after it
    {0x201B, 5},  // LE long term key negative reply
    {0x2043, 13}, // LE extended create connection
};

enum {
    BT_STEPS_COMMAND_COMPLETE = 0x0E,
    BT_STEPS_COMMAND_STATUS   = 0x0F,
    BT_STEPS_LE_META          = 0x3E,

    BT_STEPS_ACL_HEAD       = 8, // ACL and L2CAP headers
    BT_STEPS_SIGNAL_CHANNEL = 1, // Classic signalling
    BT_STEPS_CONTINUES      = 1, // packet boundary flag: not the start of an L2CAP packet
    BT_STEPS_LAST_SIGNAL    = 7, // reject, connection, configuration, disconnection
};

// =============================================================================
// Helpers
// =============================================================================

static size_t bt_steps_find(const bt_steps_rule_t *rules, size_t count, uint16_t code, size_t length)
{
    for (size_t i = 0; i < count; i++) {
        if (rules[i].code == code) {
            return length < rules[i].keep ? length : rules[i].keep;
        }
    }
    return 0;
}

static uint16_t bt_steps_u16(const uint8_t *bytes)
{
    return (uint16_t)(bytes[0] | (bytes[1] << 8));
}

#define BT_STEPS_FIND(rules, code, length) bt_steps_find(rules, sizeof(rules) / sizeof(rules)[0], code, length)

// =============================================================================
// Public API
// =============================================================================

size_t bt_steps_event(const uint8_t *event, size_t length)
{
    if (length < 3) {
        return 0;
    }
    // Answers to a command above, if it was refused.
    if (event[0] == BT_STEPS_COMMAND_STATUS || event[0] == BT_STEPS_COMMAND_COMPLETE) {
        if (length < 6) {
            return 0;
        }
        bool     status_first = event[0] == BT_STEPS_COMMAND_STATUS;
        uint8_t  status       = status_first ? event[2] : event[5];
        uint16_t opcode       = bt_steps_u16(&event[status_first ? 4 : 3]);
        return status != 0 && BT_STEPS_FIND(BT_STEPS_COMMANDS, opcode, length) > 0 ? 6 : 0;
    }
    if (event[0] == BT_STEPS_LE_META) {
        return BT_STEPS_FIND(BT_STEPS_LE_EVENTS, event[2], length);
    }
    return BT_STEPS_FIND(BT_STEPS_EVENTS, event[0], length);
}

size_t bt_steps_command(const uint8_t *command, size_t length)
{
    return length < 3 ? 0 : BT_STEPS_FIND(BT_STEPS_COMMANDS, bt_steps_u16(command), length);
}

size_t bt_steps_signal(const uint8_t *acl, size_t length, uint8_t *step)
{
    if (length < BT_STEPS_ACL_HEAD + 4 || ((acl[1] >> 4) & 3) == BT_STEPS_CONTINUES ||
        bt_steps_u16(&acl[6]) != BT_STEPS_SIGNAL_CHANNEL || acl[8] == 0 || acl[8] > BT_STEPS_LAST_SIGNAL) {
        return 0;
    }
    size_t rest = length - BT_STEPS_ACL_HEAD;
    if (rest > 12) { // the header (4) and the longest of them that is read (8)
        rest = 12;
    }
    step[0] = acl[0];
    step[1] = acl[1] & 0x0F;
    memcpy(&step[2], &acl[BT_STEPS_ACL_HEAD], rest);
    return 2 + rest;
}
