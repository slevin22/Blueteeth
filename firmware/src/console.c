/*
 * Serial console. See console.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "console.h"

#include <stdbool.h>
#include <stdio.h>
#include <string.h>

#include "bond_text.h"
#include "bonds.h"
#include "btstack.h"
#include "btstack_stdin.h"
#include "discovery.h"
#include "hardware/watchdog.h"
#include "hid_classic.h"
#include "hid_le.h"
#include "identity.h"
#include "report_log.h"
#if BT_ROAM_USB_LINK
#include "usb_link.h"
#endif

// =============================================================================
// Constants
// =============================================================================

enum {
    // An import line ("import " + the longest record) must fit.
    CONSOLE_MAX_LINE = BOND_TEXT_MAX_LINE + 16,

    CONSOLE_REBOOT_DELAY_MS = 100, // lets the last line reach the terminal
};

static const char CONSOLE_HELP[] =
    "commands:\n"
    "  help                 this list\n"
    "  addr                 active, factory and shared addresses\n"
    "  scan                 find devices for ~10 s (put the device in pairing mode)\n"
    "  pair <address>       pair a device found by scan\n"
    "  bonds                list bonds (no keys)\n"
    "  export               print identity and bonds as import lines (KEYS!)\n"
    "  import <line>        store one exported line; reboot after importing\n"
    "  forget all           delete every bond (keeps the identity)\n"
    "  stats [reset]        report timing per device (M3 capacity test)\n"
    "  reports on|off       show or hide sampled report lines\n"
    "  radio on|off         switch Bluetooth on or off\n"
#if BT_ROAM_USB_LINK
    "  usb                  USB tunnel status\n"
#endif
    "  reboot               restart the node\n";

// =============================================================================
// State
// =============================================================================

static char   console_line[CONSOLE_MAX_LINE];
static size_t console_length;
static bool   console_overflow;

// =============================================================================
// Helpers
// =============================================================================

static void console_wipe_line(void)
{
    // An import line holds keys; don't leave them in RAM (standards §1.2).
    memset(console_line, 0, sizeof console_line);
    console_length   = 0;
    console_overflow = false;
}

// Returns the text after `command` and a space if `line` starts with them.
static const char *console_argument(const char *line, const char *command)
{
    size_t len = strlen(command);
    if (strncmp(line, command, len) == 0 && line[len] == ' ') {
        return &line[len + 1];
    }
    return NULL;
}

static void console_pair(const char *text)
{
    bd_addr_t address;
    if (!bond_text_parse_address(text, address)) {
        printf("usage: pair AA:BB:CC:DD:EE:FF\n");
        return;
    }
    bool    is_le        = false;
    uint8_t address_type = 0;
    if (!discovery_lookup(address, &is_le, &address_type)) {
        printf("%s wasn't found by the last scan; run scan first\n", bd_addr_to_str(address));
        return;
    }
    if (is_le) {
        hid_le_pair(address_type, address);
    } else {
        hid_classic_pair(address);
    }
}

static void console_import(const char *text)
{
    bond_record_t record;
    bool          ok = bond_text_parse(text, &record) && bonds_import(&record);
    memset(&record, 0, sizeof record);
    if (!ok) {
        printf("import failed: line not recognised or storage full\n");
        return;
    }
    printf("imported. Reboot once every line is in.\n");
}

static void console_on_reboot(btstack_timer_source_t *timer)
{
    (void)timer;
    watchdog_reboot(0, 0, 0);
}

static void console_reboot(void)
{
    static btstack_timer_source_t reboot_timer;
    printf("rebooting\n");
    btstack_run_loop_set_timer_handler(&reboot_timer, &console_on_reboot);
    btstack_run_loop_set_timer(&reboot_timer, CONSOLE_REBOOT_DELAY_MS);
    btstack_run_loop_add_timer(&reboot_timer);
}

static void console_execute(const char *line)
{
    const char *argument;

    if (line[0] == '\0') {
        return;
    }
    if (strcmp(line, "help") == 0) {
        printf("%s", CONSOLE_HELP);
    } else if (strcmp(line, "addr") == 0) {
        identity_print_status();
    } else if (strcmp(line, "scan") == 0) {
        discovery_start();
    } else if ((argument = console_argument(line, "pair")) != NULL) {
        console_pair(argument);
    } else if (strcmp(line, "bonds") == 0) {
        bonds_list();
    } else if (strcmp(line, "export") == 0) {
        bonds_export();
    } else if ((argument = console_argument(line, "import")) != NULL) {
        console_import(argument);
    } else if (strcmp(line, "forget all") == 0) {
        bonds_forget_all();
        printf("all bonds deleted\n");
    } else if (strcmp(line, "stats") == 0) {
        report_log_print_stats();
    } else if (strcmp(line, "stats reset") == 0) {
        report_log_reset_stats();
    } else if (strcmp(line, "reports on") == 0) {
        report_log_set_printing(true);
        printf("report lines on\n");
    } else if (strcmp(line, "reports off") == 0) {
        report_log_set_printing(false);
        printf("report lines off (stats still collected)\n");
    } else if (strcmp(line, "radio on") == 0) {
        identity_power_on();
        printf("radio on\n");
    } else if (strcmp(line, "radio off") == 0) {
        hci_power_control(HCI_POWER_OFF);
        printf("radio off\n");
#if BT_ROAM_USB_LINK
    } else if (strcmp(line, "usb") == 0) {
        usb_link_print_status();
#endif
    } else if (strcmp(line, "reboot") == 0) {
        console_reboot();
    } else {
        printf("unknown command; type help\n");
    }
}

// =============================================================================
// Callbacks (run on the BTstack run loop; must not block)
// =============================================================================

static void console_on_char(char c)
{
    if (c == '\r' || c == '\n') {
        if (console_overflow) {
            printf("\nline too long; ignored\n");
        } else if (console_length > 0) {
            console_line[console_length] = '\0';
            printf("\n");
            console_execute(console_line);
        }
        console_wipe_line();
        printf("> ");
        return;
    }
    if (c == '\b' || c == 0x7F) {
        if (console_length > 0) {
            console_length--;
            printf("\b \b");
        }
        return;
    }
    if (c < 0x20 || c > 0x7E) {
        return; // ignore other control bytes and non-ASCII
    }
    if (console_length + 1 >= sizeof console_line) {
        console_overflow = true;
        return;
    }
    console_line[console_length++] = c;
    putchar(c); // echo
}

// =============================================================================
// Public API
// =============================================================================

void console_init(void)
{
    console_wipe_line();
    btstack_stdin_setup(&console_on_char);
    printf("type help for commands\n> ");
}
