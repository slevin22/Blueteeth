/*
 * Ways to connect to a bonded LE device. See pc_connect.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include <windows.h> // first: btstack.h defines ARRAYSIZE too

#include "pc_connect.h"
#include "pc_trace.h"

#include <stdio.h>
#include <string.h>

#include "hid_le.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    PC_CONNECT_LIMIT_MS       = 10000, // hid_le.c's own limit (HID_LE_CONNECT_TIMEOUT_MS)
    PC_CONNECT_RETRY_LIMIT_MS = 1000,  // the retry method: give up early, hid_le.c scans and tries at the next advert

    // HCI LE meta subevents carrying a connection result (Core 5.3, Vol 4, Part E, 7.7.65).
    PC_CONNECT_SUBEVENT_COMPLETE = 0x01,
    PC_CONNECT_SUBEVENT_ENHANCED = 0x0A,
    PC_CONNECT_STATUS_OFFSET     = 3, // event code, length, subevent, then the status

    PC_CONNECT_ADVERT_LOG_MS = 500, // adverts from the target are logged this often at most (the rest are counted)

    // The standing connect (method "wait").
    PC_WAIT_MAX_DEVICES   = 8,
    PC_WAIT_CHECK_MS      = 1000, // how often it is checked
    PC_WAIT_POKE_MS       = 50,   // after a link change: check soon
    PC_WAIT_CANCEL_MS     = 2000, // a cancel whose end event never came is given up on after this
    PC_WAIT_LOOP_MS       = 2500, // `pc waitloop`: time between the cycles
    PC_WAIT_SCAN_INTERVAL = 0x0060, // the same connection settings as pc_main.c, but the radio listens all the time
    PC_WAIT_SCAN_WINDOW   = 0x0060,
    PC_WAIT_CONN_MIN      = 0x0008,
    PC_WAIT_CONN_MAX      = 0x0018,
    PC_WAIT_LATENCY       = 4,
    PC_WAIT_TIMEOUT       = 200,
    PC_WAIT_HALF_WINDOW   = 0x0030, // what pc_main.c uses unless --connect-window full; restored when the method is left
    PC_WAIT_CREATE_OPCODE = 0x200D, // LE Create Connection
    PC_WAIT_CANCEL_OPCODE = 0x200E, // LE Create Connection Cancel
    PC_WAIT_LOOP_MIN_MS   = 1500,   // `pc waitloop`: how long it has to be pending before the next stop
    PC_WAIT_LATE_MS       = 500,    // an "unknown connection" event this soon after a cancel's answer is the cancel's
    PC_WAIT_STATES_OPCODE = 0x201C, // LE Read Supported States
    PC_WAIT_STATES_LENGTH = 8,
};

static const char *const PC_CONNECT_NAMES[PC_CONNECT_METHOD_COUNT] = {"direct", "list", "retry", "wait"};

typedef enum {
    PC_WAIT_IDLE,
    PC_WAIT_PENDING,    // a white list connect is waiting in the controller
    PC_WAIT_CANCELLING, // cancelled; its end event isn't in yet
} pc_wait_state_t;

// =============================================================================
// State
// =============================================================================

static pc_connect_method_t                    pc_connect_chosen = PC_CONNECT_DIRECT;
static pc_connect_stats_t                     pc_connect_counts;
static bool                                   pc_connect_active;   // a connection is being made
static uint32_t                               pc_connect_began_ms; // the first command of this connection
static btstack_packet_callback_registration_t pc_connect_events;
static bd_addr_t                              pc_connect_target;       // the device being connected (never printed)
static bool                                   pc_connect_target_known;
static bool                                   pc_connect_ignore;       // the test switch: don't answer adverts
static pc_wait_state_t                        pc_wait_state;
static uint8_t                                pc_wait_types[PC_WAIT_MAX_DEVICES];
static uint8_t                                pc_wait_addresses[PC_WAIT_MAX_DEVICES][BD_ADDR_LEN]; // never printed
static int                                    pc_wait_count;
static uint32_t                               pc_wait_cancel_ms; // when the cancel was sent
static bool                                   pc_wait_confirmed; // the adapter has answered its Create Connection
static uint32_t                               pc_wait_started_ms; // when it was started
static uint32_t                               pc_wait_late_ms;   // when the cancel was answered
static bool                                   pc_wait_late_open; // an "unknown connection" event may still follow it
static btstack_timer_source_t                 pc_wait_timer;
static int                                    pc_wait_loop_left;  // `pc waitloop`: cycles still to do
static int                                    pc_wait_loop_total;
static int                                    pc_wait_loop_ok;
static bool                                   pc_wait_loop_stopped; // this cycle's stop is done; waiting for the restart
static uint32_t                               pc_connect_adverts;      // from the target since the last timing line
static uint32_t                               pc_connect_advert_log_ms; // when the last advert line was printed
static bool                                   pc_connect_advert_logged;

// =============================================================================
// Helpers
// =============================================================================

static uint32_t pc_connect_elapsed_ms(void)
{
    return btstack_run_loop_get_time_ms() - pc_connect_began_ms;
}

// Prints the start of a timing line: the time of day to the millisecond, so it can be set against when a button
// was pressed. Only times, types and counts are logged, never an address.
static void pc_connect_timing(const char *what)
{
    SYSTEMTIME now;
    GetLocalTime(&now);
    printf("[timing %02u:%02u:%02u.%03u] %s", now.wHour, now.wMinute, now.wSecond, now.wMilliseconds, what);
}

static void pc_connect_on_advert(const uint8_t *packet)
{
    bd_addr_t address;
    gap_event_advertising_report_get_address(packet, address);
    if (!pc_connect_target_known || memcmp(address, pc_connect_target, BD_ADDR_LEN) != 0) {
        return;
    }
    pc_connect_adverts++;
    uint32_t now = btstack_run_loop_get_time_ms();
    if (pc_connect_advert_logged && now - pc_connect_advert_log_ms < PC_CONNECT_ADVERT_LOG_MS) {
        return;
    }
    pc_connect_advert_logged = true;
    pc_connect_advert_log_ms = now;
    pc_connect_timing("target advert: ");
    printf("event type %u, address type %u, %lu since the last timing line\n",
           (unsigned)gap_event_advertising_report_get_advertising_event_type(packet),
           (unsigned)gap_event_advertising_report_get_address_type(packet), (unsigned long)pc_connect_adverts);
    pc_connect_adverts = 0;
}

static uint8_t pc_connect_white_list(bd_addr_type_t address_type, const bd_addr_t address)
{
    // Only the device being connected: another bond waiting in the list could be the one that answers.
    gap_whitelist_clear();
    gap_whitelist_add(address_type, address);
    return gap_connect_with_whitelist();
}

// =============================================================================
// Helpers: the standing connect (method "wait")
// =============================================================================

static void pc_wait_arm(uint32_t ms)
{
    btstack_run_loop_remove_timer(&pc_wait_timer);
    btstack_run_loop_set_timer(&pc_wait_timer, ms);
    btstack_run_loop_add_timer(&pc_wait_timer);
}

// A link came or went, or the radio restarted: look again soon.
static void pc_wait_poke(void)
{
    pc_wait_arm(PC_WAIT_POKE_MS);
}

static bool pc_wait_same_list(const uint8_t types[], uint8_t addresses[][BD_ADDR_LEN], int count)
{
    if (count != pc_wait_count) {
        return false;
    }
    for (int i = 0; i < count; i++) {
        if (types[i] != pc_wait_types[i] || memcmp(addresses[i], pc_wait_addresses[i], BD_ADDR_LEN) != 0) {
            return false;
        }
    }
    return true;
}

static void pc_wait_start(const uint8_t types[], uint8_t addresses[][BD_ADDR_LEN], int count)
{
    gap_set_connection_parameters(PC_WAIT_SCAN_INTERVAL, PC_WAIT_SCAN_WINDOW, PC_WAIT_CONN_MIN, PC_WAIT_CONN_MAX,
                                  PC_WAIT_LATENCY, PC_WAIT_TIMEOUT, 0, 0);
    gap_whitelist_clear();
    for (int i = 0; i < count; i++) {
        gap_whitelist_add((bd_addr_type_t)types[i], addresses[i]);
    }
    uint8_t status = gap_connect_with_whitelist();
    if (status != ERROR_CODE_SUCCESS) {
        printf("[pc] standing connect can't start (status 0x%02x)\n", status);
        return;
    }
    pc_wait_state      = PC_WAIT_PENDING;
    pc_wait_confirmed  = false;
    pc_wait_started_ms = btstack_run_loop_get_time_ms();
    pc_wait_count      = count;
    memcpy(pc_wait_types, types, (size_t)count);
    memcpy(pc_wait_addresses, addresses, (size_t)count * BD_ADDR_LEN);
    pc_connect_began_ms = btstack_run_loop_get_time_ms();
    pc_connect_timing("standing connect: ");
    printf("waiting for %d device(s), full window\n", count);
}

// The periodic check: starts the standing connect when it should be there, stops it when it shouldn't, and
// restarts it when the list of devices it waits for has changed.
static void pc_wait_check(btstack_timer_source_t *timer)
{
    (void)timer;
    pc_wait_arm(PC_WAIT_CHECK_MS);
    if (pc_wait_state == PC_WAIT_CANCELLING &&
        btstack_run_loop_get_time_ms() - pc_wait_cancel_ms > PC_WAIT_CANCEL_MS) {
        printf("[pc] standing connect: no end event after the cancel; carrying on\n");
        pc_wait_state = PC_WAIT_IDLE;
    }
    uint8_t types[PC_WAIT_MAX_DEVICES];
    uint8_t addresses[PC_WAIT_MAX_DEVICES][BD_ADDR_LEN];
    int     count = 0;
    if (pc_connect_chosen == PC_CONNECT_WAIT) {
        count = hid_le_pc_wanted(types, addresses, PC_WAIT_MAX_DEVICES);
    }
    if (pc_wait_state == PC_WAIT_PENDING && (count == 0 || !pc_wait_same_list(types, addresses, count))) {
        pc_connect_wait_stop(); // the list changed, or the method was left: the next check starts it again
        return;
    }
    if (pc_wait_state == PC_WAIT_IDLE && count > 0) {
        pc_wait_start(types, addresses, count);
    }
    // `pc waitloop`: stop it, and see it come back at a later check.
    if (pc_wait_loop_stopped && pc_wait_state == PC_WAIT_PENDING && pc_wait_confirmed) {
        pc_wait_loop_ok++;
        pc_wait_loop_stopped = false;
        if (pc_wait_loop_left == 0) {
            printf("[pc] wait loop done: %d cycles, the standing connect was pending again after %d of them\n",
                   pc_wait_loop_total, pc_wait_loop_ok);
        }
    }
    if (pc_wait_loop_left > 0 && !pc_wait_loop_stopped && pc_wait_state == PC_WAIT_PENDING && pc_wait_confirmed &&
        btstack_run_loop_get_time_ms() - pc_wait_started_ms >= PC_WAIT_LOOP_MIN_MS) {
        pc_wait_loop_left--;
        pc_wait_loop_stopped = true;
        pc_connect_wait_stop();
        pc_wait_arm(PC_WAIT_LOOP_MS);
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_connect_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    if (packet_type == HCI_EVENT_PACKET && size > 0) {
        switch (hci_event_packet_get_type(packet)) {
        case BTSTACK_EVENT_STATE:
            if (btstack_event_state_get_state(packet) != HCI_STATE_WORKING) {
                pc_wait_state = PC_WAIT_IDLE; // a restarted radio has no connect pending
                pc_wait_count = 0;
            }
            pc_wait_poke();
            break;
        case HCI_EVENT_DISCONNECTION_COMPLETE:
            pc_wait_poke();
            break;
        case HCI_EVENT_COMMAND_STATUS:
            // The adapter has taken the standing connect (Create Connection is answered by a command status).
            if (hci_event_command_status_get_command_opcode(packet) == PC_WAIT_CREATE_OPCODE &&
                pc_wait_state == PC_WAIT_PENDING && hci_event_command_status_get_status(packet) == ERROR_CODE_SUCCESS) {
                pc_wait_confirmed = true;
            }
            break;
        case HCI_EVENT_COMMAND_COMPLETE:
            // Cancelling a white list connect doesn't always bring a connection complete event: the cancel's own
            // answer ends it, and a late "unknown connection" event after that is still swallowed.
            if (hci_event_command_complete_get_command_opcode(packet) == PC_WAIT_CANCEL_OPCODE &&
                pc_wait_state == PC_WAIT_CANCELLING) {
                pc_wait_state     = PC_WAIT_IDLE;
                pc_wait_late_ms   = btstack_run_loop_get_time_ms();
                pc_wait_late_open = true;
                pc_wait_poke();
            }
            if (hci_event_command_complete_get_command_opcode(packet) == PC_WAIT_STATES_OPCODE) {
                const uint8_t *returned = hci_event_command_complete_get_return_parameters(packet);
                printf("[pc] adapter's supported LE states: status 0x%02x, states", returned[0]);
                for (int i = 0; i < PC_WAIT_STATES_LENGTH; i++) {
                    printf(" %02x", returned[1 + i]);
                }
                printf("\n");
            }
            break;
        default:
            break;
        }
    }
    if (packet_type == HCI_EVENT_PACKET && size > 0 && hci_event_packet_get_type(packet) == GAP_EVENT_ADVERTISING_REPORT) {
        pc_connect_on_advert(packet);
        return;
    }
    if (packet_type != HCI_EVENT_PACKET || size <= PC_CONNECT_STATUS_OFFSET ||
        hci_event_packet_get_type(packet) != HCI_EVENT_LE_META || !pc_connect_active) {
        return;
    }
    uint8_t subevent = hci_event_le_meta_get_subevent_code(packet);
    if (subevent != PC_CONNECT_SUBEVENT_COMPLETE && subevent != PC_CONNECT_SUBEVENT_ENHANCED) {
        return;
    }
    uint8_t status    = packet[PC_CONNECT_STATUS_OFFSET];
    pc_connect_active = false;
    pc_connect_timing("connection result: ");
    printf("status 0x%02x after %lu ms, %lu target adverts since the last timing line\n", status,
           (unsigned long)pc_connect_elapsed_ms(), (unsigned long)pc_connect_adverts);
    pc_connect_adverts       = 0;
    pc_connect_advert_logged = false; // the first advert after this is logged at once
    if (status == ERROR_CODE_SUCCESS) {
        pc_connect_counts.connected++;
        pc_connect_counts.last_ms = pc_connect_elapsed_ms();
        printf("[pc] connected by %s in %lu ms\n", PC_CONNECT_NAMES[pc_connect_chosen],
               (unsigned long)pc_connect_counts.last_ms);
    } else {
        pc_connect_counts.failed++;
        printf("[pc] connect by %s ended after %lu ms (status 0x%02x)\n", PC_CONNECT_NAMES[pc_connect_chosen],
               (unsigned long)pc_connect_elapsed_ms(), status);
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_connect_init(void)
{
    pc_connect_events.callback = &pc_connect_on_event;
    hci_add_event_handler(&pc_connect_events);
    btstack_run_loop_set_timer_handler(&pc_wait_timer, &pc_wait_check);
    pc_wait_arm(PC_WAIT_CHECK_MS);
}

// The methods this build may use. The tunnel variant connects only when the service has chosen this node, by
// "direct" (plan §4.1): the standing connect would take devices meant for another room, so "wait" cannot be
// chosen there, whoever asks.
static bool pc_connect_method_allowed(pc_connect_method_t method)
{
#if BLUETEETH_USB_LINK
    return method < PC_CONNECT_METHOD_COUNT && method != PC_CONNECT_WAIT;
#else
    return method < PC_CONNECT_METHOD_COUNT;
#endif
}

void pc_connect_set_method(pc_connect_method_t method)
{
    if (pc_connect_method_allowed(method)) {
        pc_connect_method_t before = pc_connect_chosen;
        pc_connect_chosen          = method;
        if (before == PC_CONNECT_WAIT && method != PC_CONNECT_WAIT) {
            pc_connect_wait_stop();
            // The half window is pc_main.c's usual one; a node started with --connect-window full is set right again by restarting.
            gap_set_connection_parameters(PC_WAIT_SCAN_INTERVAL, PC_WAIT_HALF_WINDOW, PC_WAIT_CONN_MIN,
                                          PC_WAIT_CONN_MAX, PC_WAIT_LATENCY, PC_WAIT_TIMEOUT, 0, 0);
        }
        pc_wait_poke();
    }
}

void pc_connect_wait_stop(void)
{
    if (pc_wait_state != PC_WAIT_PENDING) {
        return;
    }
    gap_connect_cancel();
    pc_wait_cancel_ms = btstack_run_loop_get_time_ms();
    pc_wait_count     = 0;
    // A connect that BTstack hasn't sent to the adapter yet (no answer to Create Connection so far) is cancelled
    // without a word from the adapter: nothing to wait for.
    pc_wait_state = pc_wait_confirmed ? PC_WAIT_CANCELLING : PC_WAIT_IDLE;
    pc_wait_poke();
}

bool pc_connect_wait_event(const uint8_t *packet, bool *from_wait)
{
    *from_wait     = false;
    uint8_t status = gap_subevent_le_connection_complete_get_status(packet);
    if (pc_wait_state == PC_WAIT_IDLE) {
        // The late end of a cancel already answered: ours, and swallowed once.
        if (pc_wait_late_open && status == ERROR_CODE_UNKNOWN_CONNECTION_IDENTIFIER &&
            btstack_run_loop_get_time_ms() - pc_wait_late_ms < PC_WAIT_LATE_MS) {
            pc_wait_late_open = false;
            return true;
        }
        return false;
    }
    pc_wait_late_open = false;
    if (status == ERROR_CODE_SUCCESS) {
        // The standing connect's own success (a cancel that lost the race to a connection ends the same way).
        pc_wait_state = PC_WAIT_IDLE;
        pc_wait_count = 0;
        *from_wait    = true;
        pc_connect_counts.started++;
        pc_connect_counts.connected++;
        pc_connect_counts.last_ms = pc_connect_elapsed_ms();
        pc_connect_timing("connection result: ");
        printf("status 0x00 after %lu ms (standing connect), %lu target adverts since the last timing line\n",
               (unsigned long)pc_connect_counts.last_ms, (unsigned long)pc_connect_adverts);
        printf("[pc] connected by wait in %lu ms\n", (unsigned long)pc_connect_counts.last_ms);
        pc_connect_adverts       = 0;
        pc_connect_advert_logged = false;
        pc_wait_poke();
        return false;
    }
    // Our own cancel, or the standing connect failing: not a failed connection of hid_le.c's.
    pc_connect_timing("standing connect ended: ");
    printf("status 0x%02x%s\n", status, pc_wait_state == PC_WAIT_CANCELLING ? " (our cancel)" : "");
    pc_wait_state = PC_WAIT_IDLE;
    pc_wait_count = 0;
    pc_wait_poke();
    return true;
}

bool pc_connect_wait_covers(uint8_t address_type, const uint8_t address[6])
{
    if (pc_wait_state != PC_WAIT_PENDING) {
        return false;
    }
    for (int i = 0; i < pc_wait_count; i++) {
        if (pc_wait_types[i] == address_type && memcmp(pc_wait_addresses[i], address, BD_ADDR_LEN) == 0) {
            return true;
        }
    }
    return false;
}

void pc_connect_wait_loop(int cycles)
{
#if BLUETEETH_USB_LINK
    (void)cycles; // a test of the method "wait", which the tunnel variant never uses
#else
    pc_wait_loop_left    = cycles;
    pc_wait_loop_total   = cycles;
    pc_wait_loop_ok      = 0;
    pc_wait_loop_stopped = false;
    printf("[pc] wait loop: %d cycles of stopping the standing connect and letting it start again\n", cycles);
    pc_wait_poke();
#endif
}

void pc_connect_read_states(void)
{
    if (hci_can_send_command_packet_now()) {
        hci_send_cmd(&hci_le_read_supported_states);
    } else {
        printf("[pc] the adapter is busy; try again\n");
    }
}

pc_connect_method_t pc_connect_method(void)
{
    return pc_connect_chosen;
}

const char *pc_connect_method_name(pc_connect_method_t method)
{
    return method < PC_CONNECT_METHOD_COUNT ? PC_CONNECT_NAMES[method] : "?";
}

bool pc_connect_parse_method(const char *text, pc_connect_method_t *method)
{
    for (int i = 0; i < PC_CONNECT_METHOD_COUNT; i++) {
        if (strcmp(text, PC_CONNECT_NAMES[i]) == 0 && pc_connect_method_allowed((pc_connect_method_t)i)) {
            *method = (pc_connect_method_t)i;
            return true;
        }
    }
    return false;
}

uint8_t pc_connect_start(bd_addr_type_t address_type, const bd_addr_t address)
{
    pc_connect_began_ms = btstack_run_loop_get_time_ms();
    memcpy(pc_connect_target, address, BD_ADDR_LEN);
    pc_connect_target_known = true;
    uint8_t status      = pc_connect_chosen == PC_CONNECT_WHITE_LIST ? pc_connect_white_list(address_type, address)
                                                                     : gap_connect(address, address_type);
    if (status == ERROR_CODE_SUCCESS) {
        pc_connect_active = true;
        pc_connect_counts.started++;
        printf("[pc] connect started by %s\n", PC_CONNECT_NAMES[pc_connect_chosen]);
        pc_connect_timing("connect started: ");
        printf("address type %u, %lu target adverts since the last timing line\n", (unsigned)address_type,
               (unsigned long)pc_connect_adverts);
        pc_connect_adverts = 0;
        pc_trace_connect_started();
    }
    return status;
}

void pc_connect_set_ignore(bool ignore)
{
#if BLUETEETH_USB_LINK
    (void)ignore; // a test switch: in the tunnel variant a bonded device is always answered
#else
    pc_connect_ignore = ignore;
#endif
}

bool pc_connect_ignores(bd_addr_type_t address_type, const bd_addr_t address)
{
    (void)address_type;
    if (!pc_connect_ignore) {
        return false;
    }
    memcpy(pc_connect_target, address, BD_ADDR_LEN); // so pc_connect_on_advert() logs its adverts
    pc_connect_target_known = true;
    return true;
}

uint32_t pc_connect_limit_ms(void)
{
    return pc_connect_chosen == PC_CONNECT_RETRY ? PC_CONNECT_RETRY_LIMIT_MS : PC_CONNECT_LIMIT_MS;
}

bool pc_connect_is_target(const uint8_t address[6])
{
    return pc_connect_target_known && memcmp(address, pc_connect_target, BD_ADDR_LEN) == 0;
}

void pc_connect_get_stats(pc_connect_stats_t *stats)
{
    *stats = pc_connect_counts;
}

void pc_connect_reset_stats(void)
{
    memset(&pc_connect_counts, 0, sizeof pc_connect_counts);
}
