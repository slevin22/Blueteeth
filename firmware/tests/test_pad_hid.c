// Tests for pad_hid.c: what a node that is a Bluetooth controller says and hears.

#include <string.h>

#include "pad_hid.h"
#include "test_harness.h"

static size_t identity(uint8_t *out, const char *name, uint8_t neutral, size_t descriptor)
{
    const uint8_t head[PAD_IDENTITY_HEAD] = {1, 0x08, 0x25, 0x00, 2, 0x7E, 0x05, 0x09, 0x20, 1, 0};
    memcpy(out, head, sizeof head);
    size_t at = sizeof head;
    out[at++] = (uint8_t)strlen(name);
    memcpy(&out[at], name, strlen(name));
    at += strlen(name);
    out[at++] = neutral;
    memset(&out[at], 0x11, neutral);
    at += neutral;
    memset(&out[at], 0x05, descriptor);
    return at + descriptor;
}

static void test_identity(void)
{
    static uint8_t        bytes[2048];
    static pad_identity_t one, other;
    size_t                length = identity(bytes, "Pad", 3, 20);
    CHECK(pad_identity_read(bytes, length, &one));
    CHECK(one.device_class == 0x002508 && one.vendor_id == 0x057E && one.product_id == 0x2009);
    CHECK(strcmp(one.name, "Pad") == 0 && one.neutral_length == 3 && one.descriptor_length == 20);
    for (size_t cut = 0; cut < length - 19; cut++) {
        CHECK(!pad_identity_read(bytes, cut, &other)); // 20 bytes of descriptor: 1 is enough
    }
    CHECK(!pad_identity_read(bytes, identity(bytes, "", 3, 20), &other));
    CHECK(!pad_identity_read(bytes, identity(bytes, "Pad", 3, PAD_MAX_DESCRIPTOR + 1), &other));
    CHECK(!pad_identity_read(bytes, identity(bytes, "Pad", PAD_MAX_NEUTRAL + 1, 20), &other));

    CHECK(pad_identity_read(bytes, identity(bytes, "Pad", 5, 20), &other));
    CHECK(pad_identity_same(&one, &other)); // what is neutral doesn't count
    CHECK(pad_identity_mark(&one) == pad_identity_mark(&other));
    CHECK(pad_identity_read(bytes, identity(bytes, "Pat", 3, 20), &other));
    CHECK(!pad_identity_same(&one, &other) && pad_identity_mark(&one) != pad_identity_mark(&other));

    const uint8_t converted = PAD_KIND_CONVERTED;
    CHECK(pad_identity_read(&converted, 1, &other) && other.kind == PAD_KIND_CONVERTED);
    const uint8_t unknown = 9;
    CHECK(!pad_identity_read(&unknown, 1, &other));
}

static void test_hearing(void)
{
    const uint8_t rumble[] = {0xA2, 0x10, 1, 2};
    pad_says_t    says     = pad_hid_hear(rumble, sizeof rumble, true);
    CHECK(says.what == PAD_SAYS_REPORT && says.type == PAD_REPORT_OUTPUT && !says.shakes);
    CHECK(says.length == 3 && says.report[0] == 0x10);

    const uint8_t set[] = {0x53, 0x05, 9};
    says                = pad_hid_hear(set, sizeof set, false);
    CHECK(says.what == PAD_SAYS_REPORT && says.type == PAD_REPORT_FEATURE && says.shakes);
    CHECK(pad_hid_hear(set, sizeof set, true).what == PAD_SAYS_NOTHING); // not on that channel
    CHECK(pad_hid_hear(set, 1, false).shake == PAD_SHAKE_INVALID);

    const uint8_t get[] = {0x4B, 0x12, 0x40, 0x00}; // with how much fits
    says                = pad_hid_hear(get, sizeof get, false);
    CHECK(says.what == PAD_SAYS_ASK && says.type == PAD_REPORT_FEATURE && says.id == 0x12);

    const uint8_t unplug = 0x15, suspend = 0x13, report_mode = 0x71, boot_mode = 0x70, which = 0x60;
    CHECK(pad_hid_hear(&unplug, 1, false).what == PAD_SAYS_UNPLUG);
    CHECK(pad_hid_hear(&suspend, 1, false).what == PAD_SAYS_NOTHING);
    CHECK(pad_hid_hear(&report_mode, 1, false).shake == PAD_SHAKE_OK);
    CHECK(pad_hid_hear(&boot_mode, 1, false).shake == PAD_SHAKE_UNSUPPORTED);
    CHECK(pad_hid_hear(&which, 1, false).what == PAD_SAYS_PROTOCOL);
    CHECK(pad_hid_hear(&which, 0, false).what == PAD_SAYS_NOTHING);
}

static void test_queue(void)
{
    static pad_queue_t   queue;
    static const uint8_t big[PAD_MAX_REPORT + 1];
    pad_queue_reset(&queue);
    CHECK(pad_queue_next(&queue) == NULL);
    CHECK(!pad_queue_put(&queue, big, sizeof big));
    for (uint8_t i = 0; i < PAD_QUEUE + 2; i++) {
        CHECK(pad_queue_put(&queue, &i, 1));
    }
    for (uint8_t i = 2; i < PAD_QUEUE + 2; i++) { // the two oldest went
        CHECK(pad_queue_next(&queue)->data[0] == i);
        pad_queue_sent(&queue);
    }
    CHECK(pad_queue_next(&queue) == NULL);
}

int main(void)
{
    RUN_TEST(test_identity);
    RUN_TEST(test_hearing);
    RUN_TEST(test_queue);
    return test_harness_summary();
}
