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
#include "radio.h"
#include "storage.h"
#if BLUETEETH_USB_LINK
#include "tunnel_node.h"
#endif
#include "report_log.h"
#if BLUETEETH_USB_LINK
#include "usb_link.h"
#if BLUETEETH_OTA
#include "ota.h"
#include "resets.h"
#endif
#endif
#if BLUETEETH_WIFI
#include "net_link.h"
#include "node_page.h"
#include "wifi.h"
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
#if BLUETEETH_BOND_EXPORT
    "  export               print identity and bonds as import lines (KEYS!)\n"
#endif
    "  import <line>        store one exported line; reboot after importing\n"
    "  forget all           delete every bond (keeps the identity)\n"
#if BLUETEETH_OTA
    "  erase everything     before giving the node away: Wi-Fi, keys, pairings, names\n"
#endif
    "  stats [reset]        report timing per device (M3 capacity test)\n"
    "  reports on|off       show or hide sampled report lines (KEYS TYPED!), off at start\n"
    "  radio on|off         switch Bluetooth on or off\n"
#if BLUETEETH_USB_LINK
    "  usb                  USB tunnel status\n"
#endif
#if BLUETEETH_OTA
    "  resets               why the node restarted, the last few boots\n"
#endif
#if BLUETEETH_WIFI
    "  wifi                 Wi-Fi status\n"
    "  wifi join <name>     store a network and join it (asks for the password)\n"
    "  wifi forget          forget the stored network\n"
    "  wifi scan            list the 2.4 GHz networks the node can see\n"
    "  net                  tunnel-over-Wi-Fi status\n"
    "  page                 the node's own status page and Wi-Fi setup\n"
    "  wifi setup [stop]    open the Wi-Fi setup network now (as BOOTSEL held 5 s)\n"
    "  link wifi | link usb ignore the service on USB until restart (troubleshooting)\n"
#endif
    "  reboot               restart the node\n";

// =============================================================================
// State
// =============================================================================

static char   console_line[CONSOLE_MAX_LINE];
static size_t console_length;
static bool   console_overflow;
#if BLUETEETH_WIFI
// Set while the next line is a Wi-Fi password for this network: not echoed.
static char console_wifi_ssid[33];
static bool console_reading_password;
#endif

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
#if BLUETEETH_OTA
    resets_planned(RESET_PLANNED_CONSOLE);
#endif
    watchdog_reboot(0, 0, 0);
}

static void console_reboot(void)
{
    static btstack_timer_source_t reboot_timer;
    printf("rebooting\n");
    btstack_run_loop_remove_timer(&reboot_timer); // typed twice
    btstack_run_loop_set_timer_handler(&reboot_timer, &console_on_reboot);
    btstack_run_loop_set_timer(&reboot_timer, CONSOLE_REBOOT_DELAY_MS);
    btstack_run_loop_add_timer(&reboot_timer);
}

#if BLUETEETH_OTA
static void console_on_erase(btstack_timer_source_t *timer)
{
    (void)timer;
    storage_erase_all_and_restart(); // returns only if it couldn't
    printf("couldn't erase the flash; some of it may be left. Try again.\n");
}

static void console_erase(void)
{
    static btstack_timer_source_t erase_timer;
    printf("erasing. The node restarts as if new when it's done: unplug it then.\n");
    btstack_run_loop_remove_timer(&erase_timer); // typed twice
    btstack_run_loop_set_timer_handler(&erase_timer, &console_on_erase);
    btstack_run_loop_set_timer(&erase_timer, CONSOLE_REBOOT_DELAY_MS);
    btstack_run_loop_add_timer(&erase_timer);
}
#endif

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
#if BLUETEETH_OTA
    } else if (strcmp(line, "erase everything") == 0) {
        printf("This erases the Wi-Fi network, the servers' keys, every pairing, names and settings.\n"
               "The firmware stays. It can't be undone. To go ahead: erase everything yes\n");
    } else if (strcmp(line, "erase everything yes") == 0) {
        console_erase();
#endif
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
        // Same as the Nodes page's switch, and remembered like it.
        if (!radio_set_enabled(true)) {
            printf("radio already on\n");
        }
#if BLUETEETH_USB_LINK
        tunnel_node_radio_changed();
#endif
    } else if (strcmp(line, "radio off") == 0) {
        if (!radio_set_enabled(false)) {
            printf("radio already off\n");
        }
#if BLUETEETH_USB_LINK
        tunnel_node_radio_changed();
#endif
#if BLUETEETH_WIFI
    } else if (strcmp(line, "wifi") == 0) {
        wifi_print_status();
    } else if (strcmp(line, "wifi scan") == 0) {
        if (wifi_scan_start()) {
            printf("scanning; results in a few seconds\n");
        }
    } else if (strcmp(line, "page") == 0) {
        node_page_print_status();
    } else if (strcmp(line, "wifi setup") == 0) {
        node_page_setup_start(true);
    } else if (strcmp(line, "wifi setup stop") == 0) {
        node_page_setup_stop();
    } else if (strcmp(line, "net") == 0) {
        net_link_print_status();
    } else if (strcmp(line, "link wifi") == 0) {
        usb_link_set_ignored(true);
        printf("ignoring the service on USB until restart; the tunnel goes over Wi-Fi\n");
    } else if (strcmp(line, "link usb") == 0) {
        usb_link_set_ignored(false);
        printf("the service on USB is used again\n");
    } else if (strcmp(line, "wifi rejoin") == 0) {
        wifi_debug_rejoin();
        printf("leaving and joining again\n");
    } else if (strncmp(line, "wifi mode ", 10) == 0) {
        int index = line[10] - '0';
        printf(wifi_debug_set_mode(index) ? "remembered mode %d stored\n" : "can't store mode %d (0 WPA2, 1 WPA2/WPA3, 2 WPA3)\n",
               index);
    } else if (strcmp(line, "wifi forget") == 0) {
        wifi_forget();
        printf("Wi-Fi network forgotten\n");
    } else if ((argument = console_argument(line, "wifi join")) != NULL) {
        if (strlen(argument) == 0 || strlen(argument) >= sizeof console_wifi_ssid) {
            printf("usage: wifi join <network name> (at most 32 characters)\n");
        } else {
            strcpy(console_wifi_ssid, argument);
            console_reading_password = true;
            printf("password (not shown; empty for an open network): ");
        }
#endif
#if BLUETEETH_USB_LINK
    } else if (strcmp(line, "usb") == 0) {
        usb_link_print_status();
#if BLUETEETH_OTA
        ota_print_status();
#endif
#endif
#if BLUETEETH_OTA
    } else if (strcmp(line, "resets") == 0) {
        resets_print();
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
#if BLUETEETH_WIFI
        if (console_reading_password) {
            console_reading_password = false;
            console_line[console_length] = '\0';
            printf("\n");
            if (console_overflow || !wifi_set(console_wifi_ssid, console_line)) {
                printf("not stored: the password must be 8 to 63 characters\n");
            }
            memset(console_wifi_ssid, 0, sizeof console_wifi_ssid);
            console_wipe_line();
            printf("> ");
            return;
        }
#endif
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
#if BLUETEETH_WIFI
    if (console_reading_password) {
        return; // a password isn't echoed
    }
#endif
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
