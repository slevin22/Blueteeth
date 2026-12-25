// link_room.h: what a send queue takes, and which link a frame leaves on.
#include "link_room.h"
#include "test_harness.h"
#include "tunnel_frame.h"
#include "tunnel_msg.h"

int main(void)
{
    // The type is where an encoded frame has it.
    uint8_t payload[4] = {1, 2, 3, 4};
    uint8_t out[TUNNEL_MAX_FRAME];
    tunnel_frame_t frame = {.type = TUNNEL_TYPE_INPUT_REPORT, .length = 4, .payload = payload};
    size_t size = tunnel_frame_encode(&frame, out, sizeof out);
    CHECK(size > 0 && link_room_is_input(out, size));
    frame.type = TUNNEL_TYPE_DEV_DISCONNECTED;
    size       = tunnel_frame_encode(&frame, out, sizeof out);
    CHECK(size > 0 && !link_room_is_input(out, size));
    CHECK(!link_room_is_input(out, 2));
    CHECK(LINK_ROOM_TYPE_INPUT == TUNNEL_TYPE_INPUT_REPORT);

    // A USB node's queue: input stops while room is left for the rest.
    enum { PICO = 8192, PC = 65536, FRAME = 80 };
    CHECK(link_room_takes(PICO, 0, FRAME, true));
    CHECK(link_room_takes(PICO, PICO - LINK_ROOM_KEPT - FRAME, FRAME, true));
    CHECK(!link_room_takes(PICO, PICO - LINK_ROOM_KEPT - FRAME + 1, FRAME, true));
    // A disconnect still goes when input is refused, up to the last byte.
    CHECK(link_room_takes(PICO, PICO - LINK_ROOM_KEPT, FRAME, false));
    CHECK(link_room_takes(PICO, PICO - FRAME, FRAME, false));
    CHECK(!link_room_takes(PICO, PICO - FRAME + 1, FRAME, false));

    // A software node's queue holds no more old input than a USB node's.
    CHECK(link_room_takes(PC, LINK_ROOM_INPUT_MOST - FRAME, FRAME, true));
    CHECK(!link_room_takes(PC, LINK_ROOM_INPUT_MOST, FRAME, true));
    CHECK(link_room_takes(PC, LINK_ROOM_INPUT_MOST, FRAME, false));
    CHECK(link_room_takes(PC, PC - FRAME, FRAME, false));

    // Nonsense in, nothing taken.
    CHECK(!link_room_takes(PICO, PICO + 1, 1, false));
    CHECK(!link_room_takes(512, 0, 1, true)); // smaller than the room kept: no input at all
    CHECK(link_room_takes(512, 0, 1, false));

    // Over USB whenever the service speaks there, though Wi-Fi is still up.
    CHECK(link_room_over_usb(true, true));
    CHECK(link_room_over_usb(false, true));
    CHECK(link_room_over_usb(false, false)); // USB refuses it itself
    CHECK(!link_room_over_usb(true, false));
    return test_harness_summary();
}
