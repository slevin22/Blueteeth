/*
 * Tests for the update rules (docs/ota.md, protocol/tunnel.md §9 and §20.5),
 * run on both platforms' code: built with ../src/ota.c and with
 * ../esp32/main/ota_esp32.c, whose flash and boot calls are stand-ins
 * (stubs/ota/platform.h). Signatures are real, made here with test keys.
 */

#include "ota.h"

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "btstack_run_loop.h"
#include "btstack_tlv.h"
#include "fw_sign.h"
#include "mbedtls/ecdsa.h"
#include "mbedtls/platform.h"
#include "mbedtls/sha256.h"
#include "platform.h"
#include "resets.h"
#include "test_harness.h"

// =============================================================================
// Constants and state
// =============================================================================

enum {
    PARTITION  = 64 * 1024, // each of the two
    IMAGE_SIZE = 5 * 1024 + 100,
    SLOTS      = 8,
};

uint8_t test_flash[2 * PARTITION]; // the node runs from the first half

static uint8_t test_keys[SLOTS][65]; // each slot's signing key; [0] 0: not in use
static uint8_t test_minimum[3];
static bool    test_minimum_stored;
static bool    test_no_memory;
static int     test_partition = 0; // -1: no partition table
static uint8_t test_image[IMAGE_SIZE];
static char    test_board[24];
watchdog_hw_t  test_watchdog;

// =============================================================================
// Stand-ins: the node
// =============================================================================

const uint8_t *net_link_signing_key(uint8_t slot)
{
    return slot < SLOTS && test_keys[slot][0] == 0x04 ? test_keys[slot] : NULL;
}

static int store_get(void *context, uint32_t tag, uint8_t *buffer, uint32_t size)
{
    (void)context, (void)tag;
    if (!test_minimum_stored || size < sizeof test_minimum) {
        return 0;
    }
    memcpy(buffer, test_minimum, sizeof test_minimum);
    return sizeof test_minimum;
}

static int store_set(void *context, uint32_t tag, const uint8_t *data, uint32_t size)
{
    (void)context, (void)tag;
    CHECK(size == sizeof test_minimum);
    memcpy(test_minimum, data, sizeof test_minimum);
    test_minimum_stored = true;
    return 0;
}

static const btstack_tlv_t test_store = {.get_tag = store_get, .store_tag = store_set};

void btstack_tlv_get_instance(const btstack_tlv_t **tlv, void **context)
{
    *tlv     = &test_store;
    *context = NULL;
}

// clang-format off
void btstack_run_loop_set_timer(btstack_timer_source_t *t, uint32_t ms) { (void)t, (void)ms; }
void btstack_run_loop_set_timer_handler(btstack_timer_source_t *t, void (*p)(btstack_timer_source_t *)) { (void)t, (void)p; }
void btstack_run_loop_add_timer(btstack_timer_source_t *t) { (void)t; }
int  btstack_run_loop_remove_timer(btstack_timer_source_t *t) { (void)t; return 0; }
void resets_note(uint8_t state) { (void)state; }
void resets_planned(uint8_t why) { (void)why; }
void wifi_leave_for_restart(void) {}
// clang-format on

static void *test_calloc(size_t count, size_t size)
{
    return test_no_memory ? NULL : calloc(count, size);
}

// =============================================================================
// Stand-ins: the Pico
// =============================================================================

// clang-format off
absolute_time_t get_absolute_time(void) { return 0; }
uint32_t to_ms_since_boot(absolute_time_t time) { return (uint32_t)time; }
bool rom_get_boot_info(boot_info_t *info) { info->partition = (int8_t)test_partition; info->tbyb_and_update_info = 0; return true; }
int  rom_get_b_partition(uint partition) { return partition == 0 ? 1 : -1; }
int  rom_explicit_buy(uint8_t *buffer, uint32_t size) { (void)buffer, (void)size; return 0; }
void rom_flash_flush_cache(void) {}
int  rom_reboot(uint32_t f, uint32_t d, uint32_t a, uint32_t b) { (void)f, (void)d, (void)a, (void)b; return 0; }
int  flash_safe_execute(void (*run)(void *), void *param, uint32_t ms) { (void)ms; run(param); return PICO_OK; }
void flash_range_erase(uint32_t offset, size_t count) { memset(&test_flash[offset], 0xFF, count); }
void flash_range_program(uint32_t offset, const uint8_t *data, size_t count) { memcpy(&test_flash[offset], data, count); }
void watchdog_update(void) {}
void watchdog_enable(uint32_t ms, bool pause) { (void)ms, (void)pause; }
void watchdog_reboot(uint32_t pc, uint32_t sp, uint32_t ms) { (void)pc, (void)sp, (void)ms; }
bool watchdog_enable_caused_reboot(void) { return false; }
// clang-format on

int rom_get_partition_table_info(uint32_t *out, uint32_t words, uint32_t flags)
{
    (void)flags;
    CHECK(words >= 3);
    out[1] = PARTITION / FLASH_SECTOR_SIZE | (2 * PARTITION / FLASH_SECTOR_SIZE - 1)
                                                 << PICOBIN_PARTITION_LOCATION_LAST_SECTOR_LSB;
    return 3;
}

// =============================================================================
// Stand-ins: the ESP32
// =============================================================================

static const esp_partition_t test_running = {PARTITION, "ota_0"};
static const esp_partition_t test_other   = {PARTITION, "ota_1"};
static size_t                test_written;
static int                   test_open; // update handles begun and not ended

// clang-format off
const char *esp_err_to_name(esp_err_t err) { (void)err; return "?"; }
esp_reset_reason_t esp_reset_reason(void) { return ESP_RST_POWERON; }
void      esp_restart(void) {}
esp_err_t esp_task_wdt_add(void *task) { (void)task; return ESP_OK; }
esp_err_t esp_task_wdt_reset(void) { return ESP_OK; }
size_t    heap_caps_get_largest_free_block(uint32_t caps) { (void)caps; return 1234; }
const esp_partition_t *esp_ota_get_running_partition(void) { return &test_running; }
const esp_partition_t *esp_ota_get_next_update_partition(const esp_partition_t *from) { (void)from; return test_partition < 0 ? NULL : &test_other; }
esp_err_t esp_ota_get_state_partition(const esp_partition_t *p, esp_ota_img_states_t *s) { (void)p; *s = ESP_OTA_IMG_UNDEFINED; return ESP_OK; }
esp_err_t esp_ota_mark_app_valid_cancel_rollback(void) { return ESP_OK; }
esp_err_t esp_ota_mark_app_invalid_rollback_and_reboot(void) { return ESP_OK; }
esp_err_t esp_ota_end(esp_ota_handle_t handle) { (void)handle; test_open--; return ESP_OK; }
esp_err_t esp_ota_abort(esp_ota_handle_t handle) { (void)handle; test_open--; return ESP_OK; }
esp_err_t esp_ota_set_boot_partition(const esp_partition_t *p) { (void)p; return ESP_OK; }
// clang-format on

esp_err_t esp_ota_begin(const esp_partition_t *partition, size_t size, esp_ota_handle_t *handle)
{
    CHECK(partition == &test_other && size == OTA_WITH_SEQUENTIAL_WRITES);
    *handle      = 1;
    test_written = 0;
    test_open++;
    return ESP_OK;
}

esp_err_t esp_ota_write(esp_ota_handle_t handle, const void *data, size_t size)
{
    (void)handle;
    memcpy(&test_flash[PARTITION + test_written], data, size);
    test_written += size;
    return ESP_OK;
}

esp_err_t esp_partition_read(const esp_partition_t *partition, size_t at, void *out, size_t size)
{
    (void)partition;
    memcpy(out, &test_flash[PARTITION + at], size);
    return ESP_OK;
}

esp_err_t esp_ota_get_partition_description(const esp_partition_t *partition, esp_app_desc_t *out)
{
    (void)partition;
    snprintf(out->project_name, sizeof out->project_name, "roambt_%s", test_board);
    return ESP_OK;
}

// =============================================================================
// Helpers: signed requests
// =============================================================================

static int test_random(void *context, unsigned char *out, size_t length)
{
    (void)context;
    for (size_t i = 0; i < length; i++) {
        out[i] = (unsigned char)rand();
    }
    return 0;
}

// The key pair whose secret is `secret`: its public key, and with `message` a
// signature over it.
static void test_sign(uint8_t secret, uint8_t public_key[65], const uint8_t *message, size_t length,
                      uint8_t signature[64])
{
    mbedtls_ecp_group group;
    mbedtls_ecp_point point;
    mbedtls_mpi       d, r, s;
    size_t            written;
    mbedtls_ecp_group_init(&group);
    mbedtls_ecp_point_init(&point);
    mbedtls_mpi_init(&d);
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);
    CHECK(mbedtls_ecp_group_load(&group, MBEDTLS_ECP_DP_SECP256R1) == 0);
    CHECK(mbedtls_mpi_lset(&d, secret) == 0);
    if (public_key != NULL) {
        CHECK(mbedtls_ecp_mul(&group, &point, &d, &group.G, test_random, NULL) == 0);
        CHECK(mbedtls_ecp_point_write_binary(&group, &point, MBEDTLS_ECP_PF_UNCOMPRESSED, &written,
                                             public_key, 65) == 0);
    }
    if (message != NULL) {
        uint8_t hash[32];
        CHECK(mbedtls_sha256(message, length, hash, 0) == 0);
        CHECK(mbedtls_ecdsa_sign(&group, &r, &s, &d, hash, sizeof hash, test_random, NULL) == 0);
        CHECK(mbedtls_mpi_write_binary(&r, signature, 32) == 0);
        CHECK(mbedtls_mpi_write_binary(&s, signature + 32, 32) == 0);
    }
    mbedtls_mpi_free(&s);
    mbedtls_mpi_free(&r);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_point_free(&point);
    mbedtls_ecp_group_free(&group);
}

typedef struct {
    uint8_t  major, minor, patch;
    uint32_t size;
    uint8_t  secret; // whose key signs it
    uint8_t  flags;
    uint8_t  slot;
    size_t   length; // of the request sent
} request_t;

static const request_t GOOD = {0, 13, 9, IMAGE_SIZE, 1, 0, 0, 105};

static size_t make_request(const request_t *r, uint8_t out[106])
{
    const uint8_t version[3] = {r->major, r->minor, r->patch};
    uint8_t       hash[32];
    uint8_t       message[FW_SIGN_MESSAGE_SIZE];
    CHECK(mbedtls_sha256(test_image, sizeof test_image, hash, 0) == 0);
    fw_sign_message(version, r->size, hash, message);
    for (int i = 0; i < 4; i++) {
        out[i] = (uint8_t)(r->size >> (8 * i));
    }
    memcpy(out + 4, hash, 32);
    memcpy(out + 36, version, 3);
    test_sign(r->secret, NULL, message, sizeof message, out + 39);
    out[103] = r->flags;
    out[104] = r->slot;
    out[105] = 0;
    return r->length;
}

static uint16_t last_chunk;

static uint8_t begin(const request_t *r)
{
    uint8_t payload[106];
    uint8_t reply[3];
    size_t  length = make_request(r, payload);
    CHECK(ota_on_begin(payload, length, reply) == sizeof reply);
    last_chunk = (uint16_t)(reply[1] | reply[2] << 8);
    return reply[0];
}

static uint8_t data_at(uint32_t at, size_t size, uint32_t *next)
{
    uint8_t payload[4 + OTA_CHUNK + 1];
    uint8_t reply[5];
    for (int i = 0; i < 4; i++) {
        payload[i] = (uint8_t)(at >> (8 * i));
    }
    memset(payload + 4, 0, sizeof payload - 4);
    if (at < sizeof test_image) {
        size_t left = sizeof test_image - at;
        memcpy(payload + 4, &test_image[at], size < left ? size : left);
    }
    CHECK(ota_on_data(payload, 4 + size, reply) == sizeof reply);
    *next = (uint32_t)reply[0] | (uint32_t)reply[1] << 8 | (uint32_t)reply[2] << 16 |
            (uint32_t)reply[3] << 24;
    return reply[4];
}

// Sends the image from `from` on.
static void send_from(uint32_t from)
{
    uint32_t next = from;
    uint8_t  status = OTA_ACK_OK;
    while (next < sizeof test_image && status == OTA_ACK_OK) {
        size_t left = sizeof test_image - next;
        status      = data_at(next, left < OTA_CHUNK ? left : OTA_CHUNK, &next);
    }
    CHECK(status == OTA_ACK_OK);
}

static void put_u32(uint8_t *out, uint32_t value)
{
    for (int i = 0; i < 4; i++) {
        out[i] = (uint8_t)(value >> (8 * i));
    }
}

// An image that says it is for `board`, the way each platform looks.
static void make_image(const char *board)
{
    memset(test_image, 0x5A, sizeof test_image);
    snprintf(test_board, sizeof test_board, "%s", board);
    // The Pico's binary info: header, a table of one entry, the entry, its text.
    put_u32(&test_image[256], 0x7188ebf2);
    put_u32(&test_image[260], XIP_BASE + 512);
    put_u32(&test_image[264], XIP_BASE + 516);
    put_u32(&test_image[272], 0xe71aa390);
    put_u32(&test_image[512], XIP_BASE + 520);
    put_u32(&test_image[520], 6 | 0x5052u << 16);
    put_u32(&test_image[524], 0xb63cffbb);
    put_u32(&test_image[528], XIP_BASE + 540);
    snprintf((char *)&test_image[540], 32, "%s", board);
}

static void setup(void)
{
    ota_session_started();
    test_no_memory      = false;
    test_partition      = 0;
    test_minimum_stored = false;
    memset(test_keys, 0, sizeof test_keys);
    test_sign(1, test_keys[0], NULL, 0, NULL);
    test_sign(3, test_keys[3], NULL, 0, NULL);
    make_image(BLUETEETH_BOARD_NAME);
}

// =============================================================================
// Tests: UPDATE_BEGIN
// =============================================================================

static void a_good_request_is_accepted(void)
{
    setup();
    request_t r = GOOD;
    CHECK(begin(&r) == OTA_READY_OK && last_chunk == OTA_CHUNK);
    r.length = 104;
    CHECK(begin(&r) == OTA_READY_OK);
    r.length = 103;
    CHECK(begin(&r) == OTA_READY_OK);
}

static void requests_of_other_lengths_are_refused(void)
{
    setup();
    request_t r = GOOD;
    r.length    = 39; // from before signatures
    CHECK(begin(&r) == OTA_READY_UNSIGNED);
    const size_t bad[] = {0, 38, 40, 102, 106};
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        r.length = bad[i];
        CHECK(begin(&r) == OTA_READY_BAD);
    }
}

static void sizes_must_fit_the_partition(void)
{
    setup();
    request_t r = GOOD;
    r.size      = 0;
    CHECK(begin(&r) == OTA_READY_TOO_BIG);
    r.size = PARTITION + 1;
    CHECK(begin(&r) == OTA_READY_TOO_BIG);
    r.size = PARTITION;
    CHECK(begin(&r) == OTA_READY_OK);
    test_partition = -1;
    CHECK(begin(&r) == OTA_READY_NO_TABLE);
}

static void older_versions_need_the_flag_and_stay_above_the_floor(void)
{
    setup();
    request_t r = GOOD;
    r.patch     = BLUETEETH_VERSION_PATCH;
    CHECK(begin(&r) == OTA_READY_OK);
    r.patch = BLUETEETH_VERSION_PATCH - 1;
    CHECK(begin(&r) == OTA_READY_TOO_OLD);
    r.flags = 1;
    CHECK(begin(&r) == OTA_READY_OK);
    r.length = 103; // the flags byte isn't sent
    CHECK(begin(&r) == OTA_READY_TOO_OLD);
    r       = GOOD;
    r.minor = 11;
    r.patch = 12;
    r.flags = 1;
    CHECK(begin(&r) == OTA_READY_TOO_OLD);

    // Not below what it has run either.
    const uint8_t ran[3] = {0, 14, 0};
    memcpy(test_minimum, ran, sizeof ran);
    test_minimum_stored = true;
    CHECK(begin(&GOOD) == OTA_READY_TOO_OLD);
}

static void the_named_slots_key_must_have_signed(void)
{
    setup();
    request_t r = GOOD;
    r.secret    = 3;
    CHECK(begin(&r) == OTA_READY_UNSIGNED);
    r.slot = 3;
    CHECK(begin(&r) == OTA_READY_OK);
    r.length = 104; // no slot byte: slot 0
    CHECK(begin(&r) == OTA_READY_UNSIGNED);
    r      = GOOD;
    r.slot = 5; // not in use
    CHECK(begin(&r) == OTA_READY_UNSIGNED);
    r.slot = 8;
    CHECK(begin(&r) == OTA_READY_UNSIGNED);
}

static void the_first_thing_wrong_is_the_answer(void)
{
    setup();
    request_t r = GOOD; // too big, too old, no such slot, wrong key
    r.size      = PARTITION + 1;
    r.patch     = 0;
    r.slot      = 5;
    r.secret    = 7;
    CHECK(begin(&r) == OTA_READY_TOO_BIG);
    r.size = IMAGE_SIZE;
    CHECK(begin(&r) == OTA_READY_TOO_OLD);
}

static void a_check_without_memory_says_so(void)
{
    setup();
    uint8_t payload[106];
    uint8_t reply[3];
    size_t  length = make_request(&GOOD, payload);
    test_no_memory = true;
    CHECK(ota_on_begin(payload, length, reply) == sizeof reply);
    test_no_memory = false;
    CHECK(reply[0] == OTA_READY_UNCHECKED);
    CHECK((reply[1] | reply[2] << 8) == TEST_UNCHECKED_CHUNK);
    CHECK(!ota_busy());
}

// =============================================================================
// Tests: UPDATE_DATA and UPDATE_END
// =============================================================================

static void data_must_come_in_order_and_fit(void)
{
    setup();
    uint32_t next;
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_NOT_STARTED);
    CHECK(ota_on_end() == OTA_DONE_NOT_STARTED);
    CHECK(begin(&GOOD) == OTA_READY_OK);
    CHECK(data_at(OTA_CHUNK, OTA_CHUNK, &next) == OTA_ACK_OUT_OF_ORDER && next == 0);
    CHECK(data_at(0, OTA_CHUNK + 1, &next) == OTA_ACK_OUT_OF_ORDER && next == 0);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OK && next == OTA_CHUNK);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OUT_OF_ORDER && next == OTA_CHUNK);
    uint8_t reply[5];
    CHECK(ota_on_data(reply, 3, reply) == 5 && reply[4] == OTA_ACK_OUT_OF_ORDER);
    send_from(next);
    CHECK(data_at(IMAGE_SIZE, 1, &next) == OTA_ACK_OUT_OF_ORDER && next == IMAGE_SIZE);
}

static void an_update_cut_short_isnt_installed(void)
{
    setup();
    uint32_t next;
    CHECK(begin(&GOOD) == OTA_READY_OK);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OK);
    CHECK(ota_busy());
    CHECK(ota_on_end() == OTA_DONE_BAD_SIZE);
    CHECK(!ota_busy());
    CHECK(test_open == 0);
}

static void a_new_session_gives_up_the_update(void)
{
    setup();
    uint32_t next;
    CHECK(begin(&GOOD) == OTA_READY_OK);
    ota_session_started();
    CHECK(!ota_busy() && test_open == 0);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_NOT_STARTED);
}

static void an_image_that_differs_isnt_installed(void)
{
    setup();
    CHECK(begin(&GOOD) == OTA_READY_OK);
    test_image[1000] ^= 1;
    send_from(0);
    CHECK(ota_on_end() == OTA_DONE_BAD_HASH);
}

static void a_slot_changed_during_the_update_ends_it(void)
{
    setup();
    CHECK(begin(&GOOD) == OTA_READY_OK);
    send_from(0);
    test_keys[0][0] = 0; // disabled
    CHECK(ota_on_end() == OTA_DONE_BAD_SIGNATURE);

    setup();
    CHECK(begin(&GOOD) == OTA_READY_OK);
    send_from(0);
    memcpy(test_keys[0], test_keys[3], sizeof test_keys[0]); // another key
    CHECK(ota_on_end() == OTA_DONE_BAD_SIGNATURE);
}

static void an_image_for_another_board_isnt_installed(void)
{
    setup();
    make_image("another_board");
    CHECK(begin(&GOOD) == OTA_READY_OK);
    send_from(0);
    CHECK(ota_on_end() == OTA_DONE_WRONG_BOARD);
}

static void another_request_starts_over(void)
{
    setup();
    uint32_t next;
    CHECK(begin(&GOOD) == OTA_READY_OK);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OK);
    CHECK(begin(&GOOD) == OTA_READY_OK);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OK && next == OTA_CHUNK);
}

static void a_refused_request_leaves_a_running_update_alone(void)
{
    setup();
    uint32_t  next;
    request_t bad = GOOD;
    bad.size      = IMAGE_SIZE + 1000;
    bad.secret    = 7; // not our key
    CHECK(begin(&GOOD) == OTA_READY_OK);
    CHECK(data_at(0, OTA_CHUNK, &next) == OTA_ACK_OK);
    CHECK(begin(&bad) == OTA_READY_UNSIGNED);
    bad.size = PARTITION + 1;
    CHECK(begin(&bad) == OTA_READY_TOO_BIG);
    CHECK(ota_busy() && test_open <= 1);
    send_from(next);
    test_keys[0][0] = 0; // so the end is reached, and nothing is installed
    CHECK(ota_on_end() == OTA_DONE_BAD_SIGNATURE);
}

// Last: the node then waits for its restart.
static void a_good_image_is_installed_once(void)
{
    setup();
    CHECK(begin(&GOOD) == OTA_READY_OK);
    send_from(0);
    CHECK(memcmp(&test_flash[PARTITION], test_image, sizeof test_image) == 0);
    CHECK(ota_on_end() == OTA_DONE_OK);
    CHECK(ota_busy());
    CHECK(begin(&GOOD) == OTA_READY_BUSY);
    CHECK(test_open == 0);
}

int main(void)
{
    mbedtls_platform_set_calloc_free(test_calloc, free);
    ota_init();
    RUN_TEST(a_good_request_is_accepted);
    RUN_TEST(requests_of_other_lengths_are_refused);
    RUN_TEST(sizes_must_fit_the_partition);
    RUN_TEST(older_versions_need_the_flag_and_stay_above_the_floor);
    RUN_TEST(the_named_slots_key_must_have_signed);
    RUN_TEST(the_first_thing_wrong_is_the_answer);
    RUN_TEST(a_check_without_memory_says_so);
    RUN_TEST(data_must_come_in_order_and_fit);
    RUN_TEST(an_update_cut_short_isnt_installed);
    RUN_TEST(a_new_session_gives_up_the_update);
    RUN_TEST(an_image_that_differs_isnt_installed);
    RUN_TEST(a_slot_changed_during_the_update_ends_it);
    RUN_TEST(an_image_for_another_board_isnt_installed);
    RUN_TEST(another_request_starts_over);
    RUN_TEST(a_refused_request_leaves_a_running_update_alone);
    RUN_TEST(a_good_image_is_installed_once);
    return test_harness_summary();
}
