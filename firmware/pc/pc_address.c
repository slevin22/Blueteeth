/*
 * Gives the adapter the node's Bluetooth address. See pc_address.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_address.h"

#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "btstack_chipset_realtek.h"
#include "identity.h"
#include "pc_os.h"
#include "pc_storage.h"
#include "radio.h"
#include "storage.h"
#if defined(BLUETEETH_USB_LINK) && BLUETEETH_USB_LINK
#include "tunnel_node.h"
#endif

// =============================================================================
// Constants
// =============================================================================

// The adapter's own address as first seen in this data folder ("Roam Blueteeth PC Serial Number": it is also the
// base of the node serial).
#define PC_ADDRESS_OWN_TAG ((uint32_t)('P' << 24 | 'C' << 16 | 'S' << 8 | 'N'))

enum {
    PC_ADDRESS_DROP_WAIT_MS = 300, // after the drop command, which is not answered (plan §7)
    PC_ADDRESS_SEND_RETRY_MS   = 20,   // between tries to send the drop command
    PC_ADDRESS_RESTART_WAIT_MS = 1000, // after the radio is off, before it starts again
    PC_ADDRESS_CONFIG_MAX   = 1024,

    // The Realtek settings file (Linux btrtl.c's rtl_hdr / config entries): the signature 55 AB 23 87, a 16-bit
    // length of what follows, then entries of a 16-bit offset, a length byte and the data.
    PC_ADDRESS_HEADER_SIZE  = 6,
    PC_ADDRESS_ENTRY_HEAD   = 3,
    PC_ADDRESS_SETTING      = 0x0030, // where this adapter keeps its address (tools/adapter-test)
};

static const uint8_t PC_ADDRESS_SIGNATURE[4] = {0x55, 0xAB, 0x23, 0x87};

// Realtek's "drop firmware": back to the ROM, so the next start loads the firmware and its settings again.
static const hci_cmd_t pc_address_drop_firmware = {0xFC66, ""};

typedef enum {
    PC_ADDRESS_IDLE,
    PC_ADDRESS_DROPPING, // the drop command is out; wait, then switch the radio off
    PC_ADDRESS_WAIT_OFF, // the radio is going off; then it starts again with the new settings
} pc_address_phase_t;

// =============================================================================
// State
// =============================================================================

static char                                   pc_address_stock[PC_STORAGE_PATH_MAX];
static char                                   pc_address_stock_folder[PC_STORAGE_PATH_MAX];
static char                                   pc_address_changed[PC_STORAGE_PATH_MAX];
static char                                   pc_address_changed_folder[PC_STORAGE_PATH_MAX];
static pc_address_phase_t                     pc_address_phase;
static int                                    pc_address_send_tries;
static bd_addr_t                              pc_address_active;       // what the radio had at its last start
static bool                                   pc_address_active_known;
static bool                                   pc_address_tried; // a change was run for the wanted address
static bd_addr_t                              pc_address_tried_for;
static btstack_timer_source_t                 pc_address_timer;
static btstack_packet_callback_registration_t pc_address_events;

// =============================================================================
// Helpers
// =============================================================================

static bool pc_address_tag_get(uint8_t address[BD_ADDR_LEN])
{
    return storage_get(PC_ADDRESS_OWN_TAG, address, BD_ADDR_LEN) == BD_ADDR_LEN;
}

static void pc_address_tag_put(const uint8_t address[BD_ADDR_LEN])
{
    storage_set(PC_ADDRESS_OWN_TAG, address, BD_ADDR_LEN);
}

// Reads the stock settings, sets (or adds) the address entry, and writes the copy. The address is stored the way
// the chip wants it: lowest byte first.
static bool pc_address_write_changed(const bd_addr_t wanted)
{
    uint8_t config[PC_ADDRESS_CONFIG_MAX];
    FILE   *file = fopen(pc_address_stock, "rb");
    if (file == NULL) {
        return false;
    }
    size_t size = fread(config, 1, sizeof config - (PC_ADDRESS_ENTRY_HEAD + BD_ADDR_LEN), file);
    bool   read = ferror(file) == 0;
    fclose(file);
    if (!read || size < PC_ADDRESS_HEADER_SIZE || memcmp(config, PC_ADDRESS_SIGNATURE, sizeof PC_ADDRESS_SIGNATURE) != 0) {
        return false;
    }
    uint16_t body = (uint16_t)(config[4] | (config[5] << 8));
    if ((size_t)body + PC_ADDRESS_HEADER_SIZE != size) {
        return false; // not the layout this expects: change nothing
    }

    uint8_t reversed[BD_ADDR_LEN];
    for (int i = 0; i < BD_ADDR_LEN; i++) {
        reversed[i] = wanted[BD_ADDR_LEN - 1 - i];
    }
    bool replaced = false;
    for (size_t at = PC_ADDRESS_HEADER_SIZE; at + PC_ADDRESS_ENTRY_HEAD <= size;) {
        uint16_t offset = (uint16_t)(config[at] | (config[at + 1] << 8));
        uint8_t  length = config[at + 2];
        if (at + PC_ADDRESS_ENTRY_HEAD + length > size) {
            return false;
        }
        if (offset == PC_ADDRESS_SETTING && length == BD_ADDR_LEN) {
            memcpy(&config[at + PC_ADDRESS_ENTRY_HEAD], reversed, BD_ADDR_LEN);
            replaced = true;
        }
        at += PC_ADDRESS_ENTRY_HEAD + length;
    }
    if (!replaced) {
        config[size++] = (uint8_t)PC_ADDRESS_SETTING;
        config[size++] = (uint8_t)(PC_ADDRESS_SETTING >> 8);
        config[size++] = BD_ADDR_LEN;
        memcpy(&config[size], reversed, BD_ADDR_LEN);
        size += BD_ADDR_LEN;
        uint16_t new_body = (uint16_t)(size - PC_ADDRESS_HEADER_SIZE);
        config[4]         = (uint8_t)new_body;
        config[5]         = (uint8_t)(new_body >> 8);
    }

    FILE *out = fopen(pc_address_changed, "wb");
    if (out == NULL) {
        return false;
    }
    bool ok = fwrite(config, 1, size, out) == size;
    return fclose(out) == 0 && ok;
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void pc_address_on_drop_wait(btstack_timer_source_t *timer)
{
    (void)timer;
    if (pc_address_phase != PC_ADDRESS_DROPPING) {
        return;
    }
    pc_address_phase = PC_ADDRESS_WAIT_OFF;
    hci_power_control(HCI_POWER_OFF);
}

static void pc_address_on_send_drop(btstack_timer_source_t *timer)
{
    (void)timer;
    if (pc_address_phase != PC_ADDRESS_DROPPING) {
        return;
    }
    uint8_t sent = hci_can_send_command_packet_now() ? hci_send_cmd(&pc_address_drop_firmware) : 0x0c; // no answer
    if (sent != 0 && ++pc_address_send_tries < 100) {
        btstack_run_loop_set_timer(&pc_address_timer, PC_ADDRESS_SEND_RETRY_MS);
        btstack_run_loop_add_timer(&pc_address_timer);
        return;
    }
    printf("[addr] drop-firmware command: %s (status 0x%02x, tries %d)\n", sent == 0 ? "sent" : "NOT sent", sent,
           pc_address_send_tries + 1);
    btstack_run_loop_set_timer_handler(&pc_address_timer, &pc_address_on_drop_wait);
    btstack_run_loop_set_timer(&pc_address_timer, PC_ADDRESS_DROP_WAIT_MS);
    btstack_run_loop_add_timer(&pc_address_timer);
}

static void pc_address_on_restart(btstack_timer_source_t *timer)
{
    (void)timer;
    pc_address_phase = PC_ADDRESS_IDLE;
    // Bluetooth may have been switched off meanwhile: then it stays off, and
    // the new settings are loaded when it is switched on.
    if (radio_enabled()) {
        hci_power_control(HCI_POWER_ON);
    }
}

// The radio is up: is its address the wanted one? If not, change it (once per wanted address).
static void pc_address_check(void)
{
    bd_addr_t own;
    bd_addr_t active;
    gap_local_bd_addr(active);
    bool changed_actual = !pc_address_active_known || memcmp(pc_address_active, active, BD_ADDR_LEN) != 0;
    memcpy(pc_address_active, active, BD_ADDR_LEN);
    pc_address_active_known = true;
    if (changed_actual) {
#if defined(BLUETEETH_USB_LINK) && BLUETEETH_USB_LINK
        tunnel_node_identity_changed(); // the service is told what the radio really has
#endif
    }
    if (!pc_address_tag_get(own)) {
        pc_address_tag_put(active); // the first start in this data folder: this is the adapter's own address
        return;
    }
    bd_addr_t wanted;
    identity_address(wanted); // the shared address if one was pushed, else the adapter's own
    if (memcmp(active, wanted, BD_ADDR_LEN) == 0) {
        if (pc_address_tried) {
            printf("[addr] the adapter's address is equal to the wanted one\n");
        }
        pc_address_tried = false;
        return;
    }
    if (pc_address_tried && memcmp(pc_address_tried_for, wanted, BD_ADDR_LEN) == 0) {
        printf("[addr] the address after the change is NOT equal to the wanted one\n");
        printf("[addr] the adapter still has another address after the change; leaving it (unplug it and plug it "
               "in again to reset it)\n");
#if defined(BLUETEETH_USB_LINK) && BLUETEETH_USB_LINK
        tunnel_node_log_info("the adapter kept its own Bluetooth address after the change to the shared one");
#endif
        return;
    }
    pc_address_tried = true;
    memcpy(pc_address_tried_for, wanted, BD_ADDR_LEN);

    // Back to its own address means its stock settings; any other address needs the changed copy.
    bool own_wanted = memcmp(wanted, own, BD_ADDR_LEN) == 0;
    if (!own_wanted && !pc_address_write_changed(wanted)) {
        printf("[addr] cannot make the changed settings (is the stock settings file there and as expected?)\n");
        return;
    }
    // The folder, not the file: BTstack makes the file's path again from it at every start of the radio (since 1.8;
    // a path set for the file alone is lost, and the stock settings loaded instead).
    btstack_chipset_realtek_set_config_folder_path(own_wanted ? pc_address_stock_folder : pc_address_changed_folder);
    printf("[addr] changing the adapter's address (%s)\n", own_wanted ? "back to its own" : "to the shared one");
    pc_address_phase = PC_ADDRESS_DROPPING;
    // Not inside the state event: BTstack cannot send a command there (status 0x0c), so try from a timer.
    pc_address_send_tries = 0;
    btstack_run_loop_set_timer_handler(&pc_address_timer, &pc_address_on_send_drop);
    btstack_run_loop_set_timer(&pc_address_timer, PC_ADDRESS_SEND_RETRY_MS);
    btstack_run_loop_add_timer(&pc_address_timer);
}

static void pc_address_on_event(uint8_t packet_type, uint16_t channel, uint8_t *packet, uint16_t size)
{
    (void)channel;
    (void)size;
    if (packet_type != HCI_EVENT_PACKET || hci_event_packet_get_type(packet) != BTSTACK_EVENT_STATE) {
        return;
    }
    switch (btstack_event_state_get_state(packet)) {
    case HCI_STATE_WORKING:
        if (pc_address_phase == PC_ADDRESS_IDLE) {
            pc_address_check();
        }
        break;
    case HCI_STATE_OFF:
        if (pc_address_phase == PC_ADDRESS_WAIT_OFF) {
            // Not inside the state event: BTstack may still be emitting it.
            btstack_run_loop_set_timer_handler(&pc_address_timer, &pc_address_on_restart);
            // adapter-test waited a second here after the radio was off, before starting it again
            btstack_run_loop_set_timer(&pc_address_timer, PC_ADDRESS_RESTART_WAIT_MS);
            btstack_run_loop_add_timer(&pc_address_timer);
        } else if (pc_address_phase == PC_ADDRESS_DROPPING) {
            // The radio went off before the change was made (switched off, or
            // restarted): nothing is under way, and it is tried again at the
            // next start.
            btstack_run_loop_remove_timer(&pc_address_timer);
            pc_address_phase = PC_ADDRESS_IDLE;
            pc_address_tried = false;
        }
        break;
    default:
        break;
    }
}

// =============================================================================
// Public API
// =============================================================================

void pc_address_set_paths(const char *stock_config_path, const char *data_folder)
{
    snprintf(pc_address_stock, sizeof pc_address_stock, "%s", stock_config_path);
    // The copy has the stock file's name, which is the one BTstack looks for in the folder it is given.
    const char *name = stock_config_path;
    for (const char *at = stock_config_path; *at != '\0'; at++) {
        if (*at == '/' || *at == PC_OS_SEPARATOR[0]) {
            name = at + 1;
        }
    }
    int folder = name > stock_config_path ? (int)(name - stock_config_path) - 1 : 0;
    snprintf(pc_address_stock_folder, sizeof pc_address_stock_folder, "%.*s", folder > 0 ? folder : 1,
             folder > 0 ? stock_config_path : ".");
    snprintf(pc_address_changed_folder, sizeof pc_address_changed_folder, "%s", data_folder);
    snprintf(pc_address_changed, sizeof pc_address_changed, "%s" PC_OS_SEPARATOR "%s", data_folder, name);
}

void pc_address_init(void)
{
    pc_address_events.callback = &pc_address_on_event;
    hci_add_event_handler(&pc_address_events);
}

void pc_address_recheck(void)
{
    if (pc_address_phase == PC_ADDRESS_IDLE && hci_get_state() == HCI_STATE_WORKING) {
        pc_address_tried = false; // a new wish, so a new try
        pc_address_check();
    }
}

bool pc_address_actual(uint8_t address[6])
{
    if (!pc_address_active_known) {
        return false;
    }
    memcpy(address, pc_address_active, BD_ADDR_LEN);
    return true;
}

bool pc_address_own(uint8_t address[6])
{
    return pc_address_tag_get(address);
}
