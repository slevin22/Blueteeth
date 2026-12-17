/*
 * Host tests for fw_image.c: finding the board an image was built for in
 * its binary info, and refusing images whose pointers leave them.
 */

#include <stdint.h>
#include <string.h>

#include "fw_image.h"
#include "test_harness.h"

enum { BASE = 0x10000000u, SIZE = 8192 };

static uint8_t image[SIZE];

static void put(uint32_t at, uint32_t value)
{
    image[at]     = (uint8_t)value;
    image[at + 1] = (uint8_t)(value >> 8);
    image[at + 2] = (uint8_t)(value >> 16);
    image[at + 3] = (uint8_t)(value >> 24);
}

// An image laid out as the SDK does: header at 0x110, the entry table at
// 0x1000 (a RAM pointer, then a program name, then the board), the
// structures at 0x1100 and the strings at 0x1200.
static void build(const char *board)
{
    memset(image, 0xFF, sizeof image);
    put(0x110, FW_IMAGE_BI_START);
    put(0x114, BASE + 0x1000);
    put(0x118, BASE + 0x100C);
    put(0x11C, BASE + 0x1300); // mapping table, unused here
    put(0x120, FW_IMAGE_BI_END);
    put(0x1000, 0x20000100u); // in RAM: skipped
    put(0x1004, BASE + 0x1100);
    put(0x1008, BASE + 0x1110);
    // Program name (another ID) and the board.
    put(0x1100, FW_IMAGE_BI_ID_STRING | (uint32_t)FW_IMAGE_BI_TAG_RP << 16);
    put(0x1104, 0x02031c86u);
    put(0x1108, BASE + 0x1200);
    put(0x1110, FW_IMAGE_BI_ID_STRING | (uint32_t)FW_IMAGE_BI_TAG_RP << 16);
    put(0x1114, FW_IMAGE_BI_ID_BOARD);
    put(0x1118, BASE + 0x1220);
    memcpy(image + 0x1200, "blueteeth_m4", 10);
    memcpy(image + 0x1220, board, strlen(board) + 1);
}

static void test_finds_the_board(void)
{
    char board[FW_IMAGE_MAX_BOARD];
    build("pico2_w");
    CHECK(fw_image_board(image, SIZE, BASE, board, sizeof board));
    CHECK_STR(board, "pico2_w");
    build("pimoroni_pico_plus2_w_rp2350");
    CHECK(fw_image_board(image, SIZE, BASE, board, sizeof board));
    CHECK_STR(board, "pimoroni_pico_plus2_w_rp2350");
}

static void test_refuses_bad_images(void)
{
    char board[FW_IMAGE_MAX_BOARD];
    // No header.
    memset(image, 0xFF, sizeof image);
    CHECK(!fw_image_board(image, SIZE, BASE, board, sizeof board));
    CHECK_STR(board, "");
    // A board string longer than the buffer.
    build("pimoroni_pico_plus2_w_rp2350");
    CHECK(!fw_image_board(image, SIZE, BASE, board, 8));
    // The table outside the image.
    build("pico_w");
    put(0x118, BASE + SIZE + 4);
    CHECK(!fw_image_board(image, SIZE, BASE, board, sizeof board));
    // The string pointer outside the image.
    build("pico_w");
    put(0x1118, BASE + SIZE);
    CHECK(!fw_image_board(image, SIZE, BASE, board, sizeof board));
    // No board entry.
    build("pico_w");
    put(0x1114, 0x12345678u);
    CHECK(!fw_image_board(image, SIZE, BASE, board, sizeof board));
    // Linked elsewhere: nothing found where expected.
    build("pico_w");
    CHECK(!fw_image_board(image, SIZE, 0x20000000u, board, sizeof board));
    // A string running off the end.
    build("pico_w");
    memset(image + 0x1220, 'x', SIZE - 0x1220);
    CHECK(!fw_image_board(image, SIZE, BASE, board, sizeof board));
}

int main(void)
{
    RUN_TEST(test_finds_the_board);
    RUN_TEST(test_refuses_bad_images);
    return test_harness_summary();
}
