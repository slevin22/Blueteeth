/*
 * What the controllers a console's node shows are. See console_kinds.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console_kinds.h"

#include <string.h>

#include "le.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    TRIGGER_FULL  = 255,
    TRIGGER_HALF  = 128, // from here on ZL and ZR count as pressed (the service's console.rs)
    TRIGGER_CLICK = 230, // a GameCube trigger clicks near its end
    TRIGGER_TOUCH = 30,  // a DualShock 3 says so much sooner

    // How far a GameCube stick goes from its centre: a real one's isn't the
    // whole byte, and games take more for a broken one.
    GAMECUBE_REACH = 105,
    GAMECUBE_PORT  = 9,    // bytes for each controller
    GAMECUBE_WIRED = 0x10, // a controller is there...
    GAMECUBE_POWER = 0x04, // ...and the adapter's second plug, for rumble

    // A DualShock 3's acceleration: 10 bits around this, 113 to 1 g.
    DUALSHOCK3_REST  = 511,
    DUALSHOCK3_ONE_G = 113,

    XBOX360_REPORT    = 20,
    DUALSHOCK3_REPORT = 49,
    GAMECUBE_REPORT   = 1 + CONSOLE_KINDS_PADS * GAMECUBE_PORT,
    XBOX_REPORT       = 20,
    PS_CLASSIC_REPORT = 2,
};
_Static_assert((int)GAMECUBE_REPORT == 37, "the adapter's report");

const console_kinds_t CONSOLE_KINDS_DEFAULT = {
    .kind    = CONSOLE_KIND_PRO,
    .count   = CONSOLE_KINDS_PADS,
    .colours = {{0x00, 0x89, 0xEB},  // blue
                {0xE6, 0x39, 0x46},  // red
                {0xF6, 0xC9, 0x45},  // yellow
                {0x2E, 0xCC, 0x71}}, // green
};

// A button of ours and the bit it is in a report.
typedef struct {
    uint32_t from;
    uint16_t to;
} button_bit_t;

// Face buttons go by their place: ours are a Pro Controller's, so B is the
// bottom one. The service has put them where the preset says.
static const button_bit_t XBOX360_BUTTONS[] = {
    {PRO_PAD_UP, 1u << 0},       {PRO_PAD_DOWN, 1u << 1},    {PRO_PAD_LEFT, 1u << 2},
    {PRO_PAD_RIGHT, 1u << 3},    {PRO_PAD_PLUS, 1u << 4},    {PRO_PAD_MINUS, 1u << 5},
    {PRO_PAD_STICK_L, 1u << 6},  {PRO_PAD_STICK_R, 1u << 7}, {PRO_PAD_L, 1u << 8},
    {PRO_PAD_R, 1u << 9},        {PRO_PAD_HOME, 1u << 10},   {PRO_PAD_B, 1u << 12},
    {PRO_PAD_A, 1u << 13},       {PRO_PAD_Y, 1u << 14},      {PRO_PAD_X, 1u << 15},
};

static const button_bit_t DUALSHOCK3_BUTTONS[] = {
    {PRO_PAD_MINUS, 1u << 0}, {PRO_PAD_STICK_L, 1u << 1}, {PRO_PAD_STICK_R, 1u << 2},
    {PRO_PAD_PLUS, 1u << 3},  {PRO_PAD_UP, 1u << 4},      {PRO_PAD_RIGHT, 1u << 5},
    {PRO_PAD_DOWN, 1u << 6},  {PRO_PAD_LEFT, 1u << 7},    {PRO_PAD_L, 1u << 10},
    {PRO_PAD_R, 1u << 11},    {PRO_PAD_X, 1u << 12},      {PRO_PAD_A, 1u << 13},
    {PRO_PAD_B, 1u << 14},    {PRO_PAD_Y, 1u << 15},
};

// How hard each is pressed, from the report's byte 14 on; 0: a trigger.
static const uint32_t DUALSHOCK3_PRESSED[] = {
    PRO_PAD_UP, PRO_PAD_RIGHT, PRO_PAD_DOWN, PRO_PAD_LEFT, 0,         0,
    PRO_PAD_L,  PRO_PAD_R,     PRO_PAD_X,    PRO_PAD_A,    PRO_PAD_B, PRO_PAD_Y,
};

// By place too: A is where a thumb rests, B left of it, X right, Y above.
static const button_bit_t GAMECUBE_BUTTONS[] = {
    {PRO_PAD_B, 1u << 0},     {PRO_PAD_Y, 1u << 1},    {PRO_PAD_A, 1u << 2},
    {PRO_PAD_X, 1u << 3},     {PRO_PAD_LEFT, 1u << 4}, {PRO_PAD_RIGHT, 1u << 5},
    {PRO_PAD_DOWN, 1u << 6},  {PRO_PAD_UP, 1u << 7},   {PRO_PAD_PLUS, 1u << 8},
    {PRO_PAD_R, 1u << 9},
};

static const button_bit_t XBOX_BUTTONS[] = {
    {PRO_PAD_UP, 1u << 0},      {PRO_PAD_DOWN, 1u << 1},    {PRO_PAD_LEFT, 1u << 2},
    {PRO_PAD_RIGHT, 1u << 3},   {PRO_PAD_PLUS, 1u << 4},    {PRO_PAD_MINUS, 1u << 5},
    {PRO_PAD_STICK_L, 1u << 6}, {PRO_PAD_STICK_R, 1u << 7},
};

// From the report's byte 4 on: A, B, X, Y, black, white.
static const uint32_t XBOX_PRESSED[] = {PRO_PAD_B, PRO_PAD_A, PRO_PAD_Y,
                                        PRO_PAD_X, PRO_PAD_R, PRO_PAD_L};

// Select, then Start: as SDL's gamecontrollerdb and OGX-Mini have the real one
// (GP2040-CE has them the other way round).
static const button_bit_t PS_CLASSIC_BUTTONS[] = {
    {PRO_PAD_X, 1u << 0},  {PRO_PAD_A, 1u << 1},    {PRO_PAD_B, 1u << 2},
    {PRO_PAD_Y, 1u << 3},  {PRO_PAD_ZL, 1u << 4},   {PRO_PAD_ZR, 1u << 5},
    {PRO_PAD_L, 1u << 6},  {PRO_PAD_R, 1u << 7},    {PRO_PAD_MINUS, 1u << 8},
    {PRO_PAD_PLUS, 1u << 9},
};

#define BUTTONS(state, table) console_bits((state)->buttons, (table), sizeof(table) / sizeof *(table))

// =============================================================================
// Helpers
// =============================================================================

static uint16_t console_bits(uint32_t buttons, const button_bit_t *table, size_t count)
{
    uint16_t bits = 0;
    for (size_t i = 0; i < count; i++) {
        bits |= (uint16_t)((buttons & table[i].from) != 0 ? table[i].to : 0);
    }
    return bits;
}

// A stick's axis, up and right the larger, as -reach to +reach.
static int32_t console_axis(uint16_t value, int32_t reach)
{
    int32_t axis = ((int32_t)value - PRO_PAD_STICK_CENTRE) * reach / PRO_PAD_STICK_REACH;
    return axis > reach ? reach : axis < -reach ? -reach : axis;
}

// How far a trigger is pulled. The button says otherwise while a press that
// waited its turn is shown (console_slots.h).
static uint8_t console_trigger(const pro_pad_state_t *state, size_t which)
{
    bool    pressed = (state->buttons & (which == 0 ? PRO_PAD_ZL : PRO_PAD_ZR)) != 0;
    uint8_t pulled  = state->triggers[which];
    if (pressed) {
        return pulled >= TRIGGER_HALF ? pulled : TRIGGER_FULL;
    }
    return pulled < TRIGGER_HALF ? pulled : 0;
}

static size_t console_xbox360(const pro_pad_state_t *state, uint8_t *report)
{
    report[1] = XBOX360_REPORT;
    le_wr16(&report[2], BUTTONS(state, XBOX360_BUTTONS));
    report[4] = console_trigger(state, 0);
    report[5] = console_trigger(state, 1);
    le_wr16(&report[6], (uint16_t)console_axis(state->left_x, INT16_MAX));
    le_wr16(&report[8], (uint16_t)console_axis(state->left_y, INT16_MAX));
    le_wr16(&report[10], (uint16_t)console_axis(state->right_x, INT16_MAX));
    le_wr16(&report[12], (uint16_t)console_axis(state->right_y, INT16_MAX));
    return XBOX360_REPORT;
}

// An axis of a Pro Controller's as a DualShock 3 has it, the high byte first.
static void console_sixaxis(uint8_t *out, int32_t accel)
{
    int32_t value = DUALSHOCK3_REST + accel * DUALSHOCK3_ONE_G / PRO_PAD_ONE_G;
    value         = value < 0 ? 0 : value > 1023 ? 1023 : value;
    out[0]        = (uint8_t)(value >> 8);
    out[1]        = (uint8_t)value;
}

static size_t console_dualshock3(const pro_pad_state_t *state, uint8_t *report)
{
    const uint8_t left = console_trigger(state, 0), right = console_trigger(state, 1);
    report[0] = 0x01;
    le_wr16(&report[2], BUTTONS(state, DUALSHOCK3_BUTTONS));
    report[3] |= (uint8_t)((left >= TRIGGER_TOUCH ? 1 : 0) | (right >= TRIGGER_TOUCH ? 2 : 0));
    report[4] = (state->buttons & PRO_PAD_HOME) != 0 ? 1 : 0;
    report[6] = (uint8_t)(0x80 + console_axis(state->left_x, 127)); // down is the larger here
    report[7] = (uint8_t)(0x80 - console_axis(state->left_y, 127));
    report[8] = (uint8_t)(0x80 + console_axis(state->right_x, 127));
    report[9] = (uint8_t)(0x80 - console_axis(state->right_y, 127));
    for (size_t i = 0; i < sizeof DUALSHOCK3_PRESSED / sizeof *DUALSHOCK3_PRESSED; i++) {
        report[14 + i] = (state->buttons & DUALSHOCK3_PRESSED[i]) != 0 ? 0xFF : 0;
    }
    report[18] = left;
    report[19] = right;
    report[29] = 0x02; // plugged in
    report[30] = 0x05; // charged
    report[31] = 0x10; // by cable, and it can rumble
    // From hid-sony: X to the right, then towards the player and up, both the
    // other way round. The gyroscope stays at rest: no source has its scale.
    console_sixaxis(&report[41], -(int32_t)state->accel[1]);
    console_sixaxis(&report[43], state->accel[0]);
    console_sixaxis(&report[45], -(int32_t)state->accel[2]);
    console_sixaxis(&report[47], 0);
    return DUALSHOCK3_REPORT;
}

static void console_gamecube_port(const pro_pad_state_t *state, uint8_t *port)
{
    const uint8_t left = console_trigger(state, 0), right = console_trigger(state, 1);
    port[0] = GAMECUBE_WIRED | GAMECUBE_POWER;
    le_wr16(&port[1], BUTTONS(state, GAMECUBE_BUTTONS));
    port[2] |= (uint8_t)((right >= TRIGGER_CLICK ? 4 : 0) | (left >= TRIGGER_CLICK ? 8 : 0));
    port[3] = (uint8_t)(0x80 + console_axis(state->left_x, GAMECUBE_REACH));
    port[4] = (uint8_t)(0x80 + console_axis(state->left_y, GAMECUBE_REACH));
    port[5] = (uint8_t)(0x80 + console_axis(state->right_x, GAMECUBE_REACH));
    port[6] = (uint8_t)(0x80 + console_axis(state->right_y, GAMECUBE_REACH));
    port[7] = left;
    port[8] = right;
}

static size_t console_xbox(const pro_pad_state_t *state, uint8_t *report)
{
    report[1] = XBOX_REPORT;
    report[2] = (uint8_t)BUTTONS(state, XBOX_BUTTONS);
    for (size_t i = 0; i < sizeof XBOX_PRESSED / sizeof *XBOX_PRESSED; i++) {
        report[4 + i] = (state->buttons & XBOX_PRESSED[i]) != 0 ? 0xFF : 0;
    }
    report[10] = console_trigger(state, 0);
    report[11] = console_trigger(state, 1);
    le_wr16(&report[12], (uint16_t)console_axis(state->left_x, INT16_MAX));
    le_wr16(&report[14], (uint16_t)console_axis(state->left_y, INT16_MAX));
    le_wr16(&report[16], (uint16_t)console_axis(state->right_x, INT16_MAX));
    le_wr16(&report[18], (uint16_t)console_axis(state->right_y, INT16_MAX));
    return XBOX_REPORT;
}

static size_t console_ps_classic(const pro_pad_state_t *state, uint8_t *report)
{
    // The D-pad is two axes of 0 to 2, 1 the middle, above the ten buttons.
    const uint32_t held = state->buttons;
    unsigned       x    = 1u + ((held & PRO_PAD_RIGHT) != 0) - ((held & PRO_PAD_LEFT) != 0);
    unsigned       y    = 1u + ((held & PRO_PAD_DOWN) != 0) - ((held & PRO_PAD_UP) != 0);
    le_wr16(report, (uint16_t)(BUTTONS(state, PS_CLASSIC_BUTTONS) | x << 10 | y << 12));
    return PS_CLASSIC_REPORT;
}

// The ring's patterns that name a player: flashing then lit, or lit at once.
static uint8_t console_ring_player(uint8_t pattern)
{
    return pattern >= 2 && pattern <= 5 ? pattern - 1u : pattern >= 6 && pattern <= 9 ? pattern - 5u : 0;
}

// =============================================================================
// Public API
// =============================================================================

uint8_t console_kinds_most(uint8_t kind)
{
    switch (kind) {
    case CONSOLE_KIND_PRO:
    case CONSOLE_KIND_XBOX360:
    case CONSOLE_KIND_GAMECUBE:
        return CONSOLE_KINDS_PADS;
    // Nobody has shown their consoles more than one on a plug.
    case CONSOLE_KIND_DUALSHOCK3:
    case CONSOLE_KIND_XBOX:
    case CONSOLE_KIND_PS_CLASSIC:
        return 1;
    default:
        return 0;
    }
}

bool console_kinds_read(const uint8_t *value, size_t length, console_kinds_t *kinds)
{
    if (length != CONSOLE_KINDS_VALUE_SIZE || value[1] == 0 ||
        value[1] > console_kinds_most(value[0])) {
        return false;
    }
    kinds->kind  = value[0];
    kinds->count = value[1];
    memcpy(kinds->colours, &value[2], sizeof kinds->colours);
    return true;
}

void console_kinds_write(const console_kinds_t *kinds, uint8_t value[CONSOLE_KINDS_VALUE_SIZE])
{
    value[0] = kinds->kind;
    value[1] = kinds->count;
    memcpy(&value[2], kinds->colours, sizeof kinds->colours);
}

uint8_t console_kinds_interfaces(const console_kinds_t *kinds)
{
    return kinds->kind == CONSOLE_KIND_GAMECUBE ? 1 : kinds->count;
}

size_t console_kinds_report(uint8_t kind, uint8_t index,
                            const pro_pad_state_t states[CONSOLE_KINDS_PADS], uint8_t used,
                            uint8_t report[CONSOLE_KINDS_REPORT_SIZE])
{
    memset(report, 0, CONSOLE_KINDS_REPORT_SIZE);
    switch (kind) {
    case CONSOLE_KIND_XBOX360:
        return console_xbox360(&states[index], report);
    case CONSOLE_KIND_DUALSHOCK3:
        return console_dualshock3(&states[index], report);
    case CONSOLE_KIND_GAMECUBE:
        report[0] = 0x21;
        for (size_t i = 0; i < CONSOLE_KINDS_PADS; i++) {
            if ((used >> i & 1) != 0) {
                console_gamecube_port(&states[i], &report[1 + i * GAMECUBE_PORT]);
            }
        }
        return GAMECUBE_REPORT;
    case CONSOLE_KIND_XBOX:
        return console_xbox(&states[index], report);
    case CONSOLE_KIND_PS_CLASSIC:
        return console_ps_classic(&states[index], report);
    default:
        return 0;
    }
}

void console_kinds_output(uint8_t kind, uint8_t index, const uint8_t *report, size_t length,
                          bool control, console_wants_t wants[CONSOLE_KINDS_PADS])
{
    console_wants_t *mine = &wants[index];
    switch (kind) {
    case CONSOLE_KIND_XBOX360:
        if (length >= 5 && report[0] == 0x00 && report[1] >= 5) {
            mine->strong = report[3];
            mine->weak   = report[4];
        } else if (length >= 3 && report[0] == 0x01) {
            mine->player = console_ring_player(report[2]);
        }
        break;
    case CONSOLE_KIND_DUALSHOCK3: {
        // By a control request the ID isn't in it, unless it's that much longer.
        const size_t id = !control || length == DUALSHOCK3_REPORT ? 1 : 0;
        if (length < id + 10 || (id == 1 && report[0] != 0x01)) {
            break;
        }
        report += id;
        mine->weak   = report[1] != 0 && report[2] == 1 ? 0xFF : 0;
        mine->strong = report[3] != 0 ? report[4] : 0;
        mine->player = 0;
        for (uint8_t light = 1; light <= CONSOLE_KINDS_PADS; light++) {
            if (report[9] == 1u << light) {
                mine->player = light;
            }
        }
        break;
    }
    case CONSOLE_KIND_GAMECUBE:
        if (length >= 1 + CONSOLE_KINDS_PADS && report[0] == 0x11) {
            for (size_t i = 0; i < CONSOLE_KINDS_PADS; i++) {
                wants[i].strong = report[1 + i] == 1 ? 0xFF : 0; // 2 stops it at once
            }
        }
        break;
    case CONSOLE_KIND_XBOX:
        if (length >= 6 && report[1] == 6) {
            mine->strong = report[3]; // the high byte of each
            mine->weak   = report[5];
        }
        break;
    default:
        break;
    }
}
