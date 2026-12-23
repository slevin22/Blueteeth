/*
 * BTstack's libusb transport, unmodified, with some calls wrapped. Included by ../pc_transport.c only.
 *
 * What the wrapping adds:
 * - only the adapter named at start-up can be opened: the original matches ports without the bus, so another device
 *   on the same ports of another bus would be opened, and reset, too;
 * - the adapter is taken from Linux's own driver before it is reset, and the firmware that driver loaded is dropped,
 *   so BTstack loads the one that comes with this program;
 * - an unplugged adapter ends nothing by itself (the original stops the program with an assertion);
 * - closing always ends: the original waits for ever for a transfer that was being handled when it was closed, or
 *   whose adapter is gone.
 */

#include <libusb.h>
#include <stdlib.h>
#include <time.h>

#include "linux/pc_usb_libusb.h"

enum {
    PC_USB_BLUETOOTH_INTERFACE = 0,
    PC_USB_PORTS_MAX           = 7, // USB's longest chain of hubs
    PC_USB_CONTROL_LIMIT_MS    = 1000,
    PC_USB_DROP_WAIT_MS        = 200, // Linux's btrtl.c waits as long: the command isn't answered
    PC_USB_CLOSE_PATIENCE      = 200, // turns of 1 ms before transfers nobody owns are given up on
};

static bool pc_usb_taken_from_linux; // since the last drop: its firmware may be Linux's
static int  pc_usb_close_turns;

static void pc_usb_wait_ms(long ms)
{
    struct timespec wait = {.tv_sec = ms / 1000, .tv_nsec = ms % 1000 * 1000000};
    nanosleep(&wait, NULL);
}

static bool pc_usb_allowed(libusb_device *device)
{
    uint8_t ports[PC_USB_PORTS_MAX];
    int     count = libusb_get_port_numbers(device, ports, sizeof ports);
    return count > 0 && pc_adapter_place_allowed(libusb_get_bus_number(device), ports, count);
}

static int pc_usb_open_allowed(libusb_device *device, libusb_device_handle **opened)
{
    if (!pc_usb_allowed(device)) {
        return LIBUSB_ERROR_ACCESS;
    }
    int result = libusb_open(device, opened);
    if (result < 0) {
        printf("[usb] cannot open the adapter: %s\n", libusb_strerror((enum libusb_error)result));
        return result;
    }
    if (libusb_kernel_driver_active(*opened, PC_USB_BLUETOOTH_INTERFACE) == 1) {
        result = libusb_detach_kernel_driver(*opened, PC_USB_BLUETOOTH_INTERFACE);
        if (result < 0) {
            printf("[usb] cannot take the adapter from Linux's driver: %s\n",
                   libusb_strerror((enum libusb_error)result));
            libusb_close(*opened);
            *opened = NULL;
            return result;
        }
        pc_usb_taken_from_linux = true;
        printf("[usb] taken from Linux's own Bluetooth driver\n");
    }
    return result;
}

static int pc_usb_claim(libusb_device_handle *opened, int interface_number)
{
    int result = libusb_claim_interface(opened, interface_number);
    if (result < 0) {
        printf("[usb] cannot claim the adapter: %s\n", libusb_strerror((enum libusb_error)result));
        return result;
    }
    if (interface_number == PC_USB_BLUETOOTH_INTERFACE && pc_usb_taken_from_linux) {
        // Realtek's "drop firmware" (0xFC66, no parameters): back to the ROM. In ROM already, it changes nothing.
        static unsigned char drop[] = {0x66, 0xFC, 0x00};
        int sent = libusb_control_transfer(opened, LIBUSB_REQUEST_TYPE_CLASS | LIBUSB_RECIPIENT_INTERFACE, 0, 0, 0,
                                           drop, sizeof drop, PC_USB_CONTROL_LIMIT_MS);
        printf("[usb] the firmware Linux loaded: %s\n", sent == (int)sizeof drop ? "dropped" : "could not be dropped");
        pc_usb_wait_ms(PC_USB_DROP_WAIT_MS);
        pc_usb_taken_from_linux = false;
    }
    return result;
}

// Every HCI command is an asynchronous control transfer: the data starts with the 8-byte setup packet.
static int pc_usb_submit(struct libusb_transfer *transfer)
{
    if (transfer->type == LIBUSB_TRANSFER_TYPE_CONTROL) {
        pc_transport_note_command(transfer->buffer + LIBUSB_CONTROL_SETUP_SIZE,
                                  (uint32_t)(transfer->length - LIBUSB_CONTROL_SETUP_SIZE));
    }
    return libusb_submit_transfer(transfer);
}

static void pc_usb_set_notifiers(libusb_context *context, libusb_pollfd_added_cb added, libusb_pollfd_removed_cb removed,
                                 void *user_data);
static int  pc_usb_handle_events(libusb_context *context, struct timeval *limit);

#define libusb_open                   pc_usb_open_allowed
#define libusb_claim_interface        pc_usb_claim
#define libusb_submit_transfer        pc_usb_submit
#define libusb_set_pollfd_notifiers   pc_usb_set_notifiers
#define libusb_handle_events_timeout  pc_usb_handle_events

#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wall"
#pragma GCC diagnostic ignored "-Wextra"
#pragma GCC diagnostic ignored "-Wunused-parameter"
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wsign-compare"
#pragma GCC diagnostic ignored "-Wpedantic"
#pragma GCC diagnostic ignored "-Wdeprecated-declarations"
#include "hci_transport_h2_libusb.c"
#pragma GCC diagnostic pop

#undef libusb_open
#undef libusb_claim_interface
#undef libusb_submit_transfer
#undef libusb_set_pollfd_notifiers
#undef libusb_handle_events_timeout

// libusb opened another file to wait on: the 1 ms poll of the run loop's own timer finds what it brings.
static void pc_usb_on_fd_added(int fd, short events, void *user_data)
{
    (void)fd;
    (void)events;
    (void)user_data;
}

// The adapter was unplugged: stop waiting on its file, which would otherwise be "ready" for ever. pc_main.c sees that
// the adapter is gone and ends the program.
static void pc_usb_on_fd_removed(int fd, void *user_data)
{
    (void)user_data;
    for (int i = 0; pollfd_data_sources != NULL && i < num_pollfds; i++) {
        if (pollfd_data_sources[i].source.fd == fd) {
            btstack_run_loop_remove_data_source(&pollfd_data_sources[i]);
        }
    }
}

static void pc_usb_set_notifiers(libusb_context *context, libusb_pollfd_added_cb added, libusb_pollfd_removed_cb removed,
                                 void *user_data)
{
    pc_usb_close_turns = 0;
    if (added != NULL && handle != NULL && pc_transport_event_packet_size == 0) {
        int size = libusb_get_max_packet_size(libusb_get_device(handle), (unsigned char)event_in_addr);
        if (size > 0) {
            pc_transport_event_packet_size = (uint16_t)size;
            printf("[usb] event pipe: maximum packet size %d\n", size);
        }
    }
    libusb_set_pollfd_notifiers(context, added != NULL ? &pc_usb_on_fd_added : NULL,
                                removed != NULL ? &pc_usb_on_fd_removed : NULL, user_data);
}

// Called by the original for what is ready, and, while closing, until every transfer has come back.
static int pc_usb_handle_events(libusb_context *context, struct timeval *limit)
{
    int result = libusb_handle_events_timeout(context, limit);
    if (libusb_state == LIB_USB_TRANSFERS_ALLOCATED) {
        return result;
    }
    // Closing: packets that came in but weren't handled yet never will be.
    init_list_head(&handle_packet_list);
    pc_usb_wait_ms(1);
    if (++pc_usb_close_turns < PC_USB_CLOSE_PATIENCE) {
        return result;
    }
    for (int i = 0; i < default_transfer_list->nbr; i++) {
        usb_transfer_list_entry_t *entry = &default_transfer_list->entries[i];
        // "Not found": libusb doesn't have it, so nothing will bring it back. The original frees it next.
        if (entry->in_flight && entry->t != NULL && libusb_cancel_transfer(entry->t) == LIBUSB_ERROR_NOT_FOUND) {
            entry->in_flight = false;
        }
    }
    return result;
}

static const hci_transport_t *pc_usb_original(void)
{
    // The ports of the adapter allowed: with them the original looks nowhere else.
    libusb_device **devices = NULL;
    if (libusb_init(NULL) == 0) {
        ssize_t count = libusb_get_device_list(NULL, &devices);
        for (ssize_t i = 0; i < count; i++) {
            if (pc_usb_allowed(devices[i])) {
                uint8_t ports[PC_USB_PORTS_MAX];
                int     length = libusb_get_port_numbers(devices[i], ports, sizeof ports);
                hci_transport_usb_set_path(length, ports);
                break;
            }
        }
        if (count >= 0) {
            libusb_free_device_list(devices, 1);
        }
        libusb_exit(NULL);
    }
    return hci_transport_usb_instance();
}

bool pc_usb_give_back(const char *path)
{
    pc_adapter_status_t status = pc_adapter_check(path);
    const char         *error  = status == PC_ADAPTER_OK ? NULL : pc_adapter_status_text(status);
    pc_adapter_allow_only(path);
    int result = LIBUSB_ERROR_NOT_FOUND;
    if (error == NULL && (result = libusb_init(NULL)) == 0) {
        libusb_device **devices = NULL;
        ssize_t         count   = libusb_get_device_list(NULL, &devices);
        result                  = LIBUSB_ERROR_NOT_FOUND;
        for (ssize_t i = 0; i < count; i++) {
            libusb_device_handle *opened = NULL;
            if (!pc_usb_allowed(devices[i])) {
                continue;
            }
            result = libusb_open(devices[i], &opened);
            if (result == 0) {
                if (libusb_kernel_driver_active(opened, PC_USB_BLUETOOTH_INTERFACE) == 0) {
                    result = libusb_attach_kernel_driver(opened, PC_USB_BLUETOOTH_INTERFACE);
                }
                libusb_close(opened);
            }
            break;
        }
        if (count >= 0) {
            libusb_free_device_list(devices, 1);
        }
        libusb_exit(NULL);
    }
    if (error == NULL && result < 0) {
        error = libusb_strerror((enum libusb_error)result);
    }
    if (error != NULL) {
        printf("{\"ok\":false,\"error\":\"%s\"}\n", error);
        return false;
    }
    printf("{\"ok\":true}\n");
    return true;
}
