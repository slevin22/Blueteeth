/*
 * The node's own small web pages (docs/gui-plan.md, "Small setup and status
 * page on each node"; protocol/tunnel.md §13 keys 0x0C and 0x0D).
 *
 * Status page: plain HTTP on port 80 of the node's Wi-Fi address, read-only
 * (no settings, no forms), refreshed by the browser every 30 s. Shows the
 * room, firmware, uptime, Wi-Fi, the link to the Blueteeth computer and
 * how many devices are connected, with their signal. Anyone on the network can
 * open it, so it names neither the Wi-Fi network nor a device, and has no
 * addresses, keys or passwords. Off unless node setting 0x0C turns it on.
 *
 * Wi-Fi setup without a computer: holding BOOTSEL for 5 s, when no network
 * is stored or the stored one hasn't been joined for 3 minutes, scans for
 * networks and opens the access point "Blueteeth-setup-<last 4 of the serial>"
 * for 10 minutes: WPA2 with the node's own password (setup_password.h), which
 * the Blueteeth window and the console show; one DHCP lease, a DNS that
 * answers everything with the node (so phones show the page as a sign-in page). Its page lists the
 * networks and takes a name and password; the POST must carry the session's
 * random token and come from the access point's own subnet. The password is
 * stored like WIFI_SETUP's (wifi_set), never shown or logged; then the access
 * point closes and the node joins. Threat model: docs/gui-plan.md.
 *
 * Everything runs in the CYW43 async context (lwIP and BTstack callbacks).
 * RAM: two connections with 2 KB request buffers and one 6 KB page buffer.
 */

#ifndef NODE_PAGE_H
#define NODE_PAGE_H

#include <stdbool.h>

// Starts serving (if node setting 0x0C allows). Call after wifi_init.
void node_page_init(void);

// Node setting 0x0C changed: opens or closes the status page.
void node_page_setting_changed(void);

// Starts Wi-Fi setup (BOOTSEL held 5 s, or the console's `wifi setup`,
// which passes `forced` to skip the "no Wi-Fi for 3 minutes" rule). Returns
// whether it started.
bool node_page_setup_start(bool forced);

// Ends Wi-Fi setup early (console).
void node_page_setup_stop(void);

// Whether the setup access point is on (the light blinks fast meanwhile).
bool node_page_setup_active(void);

// A Wi-Fi scan ended (wifi.c).
void node_page_scan_done(bool ok);

// Prints the page's state (console `page`).
void node_page_print_status(void);

// The setup network's name.
enum { NODE_PAGE_SETUP_NAME = 32 };
void node_page_setup_name(char out[NODE_PAGE_SETUP_NAME]);

#endif // NODE_PAGE_H
