/*
 * The one USB Bluetooth adapter this program may open, on Linux. See ../pc_adapter.h.
 *
 * An adapter's path here is made up by this program from where it is plugged in, as udev's ID_PATH is:
 *
 *   usb-2c0a:8761-0000:00:14.0-2.3     (USB ID, USB controller, ports)
 *
 * The bus number isn't in it (it can change at a restart), nor the serial number (adapters of one model often share
 * one). Plugged in elsewhere, an adapter has another path.
 */

// =============================================================================
// Includes
// =============================================================================

#include "pc_adapter.h"
#include "pc_usb_libusb.h"

#include <dirent.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <unistd.h>

// =============================================================================
// Constants
// =============================================================================

#ifndef PC_ADAPTER_SYSFS // the test has its own
#define PC_ADAPTER_SYSFS "/sys/bus/usb/devices"
#endif
#define PC_ADAPTER_TEXT_MAX  128
#define PC_ADAPTER_SYSFS_MAX 512 // PC_ADAPTER_SYSFS, a name (at most 255) and a file

// =============================================================================
// Types
// =============================================================================

typedef struct {
    char     name[64]; // what sysfs calls it, such as "1-2.3"
    char     path[PC_ADAPTER_PATH_MAX];
    char     product[PC_ADAPTER_TEXT_MAX]; // the name the adapter gives itself
    char     driver[PC_ADAPTER_TEXT_MAX];  // the driver of its Bluetooth interface; "" for none
    char     node[64];                     // its file under /dev/bus/usb
    uint16_t vendor_id;
    uint16_t product_id;
} pc_adapter_found_t;

// =============================================================================
// State
// =============================================================================

static char pc_adapter_allowed_path[PC_ADAPTER_PATH_MAX];
static char pc_adapter_last_name[64]; // where pc_adapter_check last found its adapter

// =============================================================================
// Helpers
// =============================================================================

// The first line of a device's sysfs file; "" when it has none.
static void pc_adapter_read(const char *name, const char *file, char *text, size_t text_size)
{
    char path[PC_ADAPTER_SYSFS_MAX];
    text[0] = '\0';
    snprintf(path, sizeof path, "%s/%s/%s", PC_ADAPTER_SYSFS, name, file);
    FILE *source = fopen(path, "r");
    if (source == NULL) {
        return;
    }
    if (fgets(text, (int)text_size, source) != NULL) {
        text[strcspn(text, "\r\n")] = '\0';
    }
    fclose(source);
}

static uint16_t pc_adapter_read_hex(const char *name, const char *file)
{
    char text[16];
    pc_adapter_read(name, file, text, sizeof text);
    return (uint16_t)strtoul(text, NULL, 16);
}

// The USB controller the device `name` hangs from: the folder above "usbN" in where its link points, such as
// /sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2.3.
static bool pc_adapter_controller(const char *name, char *controller, size_t controller_size)
{
    char path[PC_ADAPTER_SYSFS_MAX];
    snprintf(path, sizeof path, "%s/%s", PC_ADAPTER_SYSFS, name);
    char *real = realpath(path, NULL);
    if (real == NULL) {
        return false;
    }
    bool  ok   = false;
    char *hub  = strstr(real, "/usb");
    while (hub != NULL && (hub[4] < '0' || hub[4] > '9')) {
        hub = strstr(hub + 1, "/usb");
    }
    if (hub != NULL) {
        *hub        = '\0';
        char *slash = strrchr(real, '/');
        if (slash != NULL) {
            ok = (size_t)snprintf(controller, controller_size, "%s", slash + 1) < controller_size;
        }
    }
    free(real);
    return ok;
}

// Fills `found` for the USB device sysfs calls `name` ("1-2.3"); false when it is not one, or its files are gone.
static bool pc_adapter_describe(const char *name, pc_adapter_found_t *found)
{
    const char *ports = strchr(name, '-');
    if (ports == NULL || strchr(name, ':') != NULL || strlen(name) >= sizeof found->name) {
        return false; // a root hub, or an interface of a device
    }
    memset(found, 0, sizeof *found);
    snprintf(found->name, sizeof found->name, "%s", name);
    found->vendor_id  = pc_adapter_read_hex(name, "idVendor");
    found->product_id = pc_adapter_read_hex(name, "idProduct");
    char controller[PC_ADAPTER_TEXT_MAX];
    if (found->vendor_id == 0 || !pc_adapter_controller(name, controller, sizeof controller)) {
        return false;
    }
    snprintf(found->path, sizeof found->path, "usb-%04x:%04x-%s-%s", found->vendor_id, found->product_id, controller,
             ports + 1);
    pc_adapter_read(name, "product", found->product, sizeof found->product);

    char bus[16];
    char device[16];
    pc_adapter_read(name, "busnum", bus, sizeof bus);
    pc_adapter_read(name, "devnum", device, sizeof device);
    snprintf(found->node, sizeof found->node, "/dev/bus/usb/%03d/%03d", atoi(bus), atoi(device));

    char link[PC_ADAPTER_SYSFS_MAX];
    char target[PATH_MAX];
    snprintf(link, sizeof link, "%s/%s:1.0/driver", PC_ADAPTER_SYSFS, name);
    ssize_t length = readlink(link, target, sizeof target - 1);
    if (length > 0) {
        target[length]    = '\0';
        const char *slash = strrchr(target, '/');
        snprintf(found->driver, sizeof found->driver, "%.*s", (int)sizeof found->driver - 1,
                 slash != NULL ? slash + 1 : target);
    }
    return true;
}

// Calls `use` for every USB device until it returns false.
static void pc_adapter_each(bool (*use)(const pc_adapter_found_t *found, void *context), void *context)
{
    DIR *devices = opendir(PC_ADAPTER_SYSFS);
    if (devices == NULL) {
        return;
    }
    pc_adapter_found_t   found;
    const struct dirent *entry;
    while ((entry = readdir(devices)) != NULL) {
        if (pc_adapter_describe(entry->d_name, &found) && !use(&found, context)) {
            break;
        }
    }
    closedir(devices);
}

typedef struct {
    const char         *path;
    pc_adapter_status_t status;
} pc_adapter_wanted_t;

static bool pc_adapter_check_one(const pc_adapter_found_t *found, void *context)
{
    pc_adapter_wanted_t *wanted = context;
    if (strcasecmp(found->path, wanted->path) != 0) {
        return true;
    }
    snprintf(pc_adapter_last_name, sizeof pc_adapter_last_name, "%s", found->name);
    if (!pc_adapter_model_is_supported(found->vendor_id, found->product_id)) {
        wanted->status = PC_ADAPTER_WRONG_MODEL;
    } else if (access(found->node, R_OK | W_OK) != 0) {
        wanted->status = PC_ADAPTER_NO_ACCESS;
    } else {
        wanted->status = PC_ADAPTER_OK;
    }
    return false;
}

static bool pc_adapter_print_one(const pc_adapter_found_t *found, void *context)
{
    if (pc_adapter_model_is_supported(found->vendor_id, found->product_id)) {
        int *count = context;
        ++*count;
        printf("adapter %d: %s\n  driver: %s%s\n", *count, found->path, found->driver[0] ? found->driver : "none",
               access(found->node, R_OK | W_OK) == 0 ? "" : " (this account may not open it)");
    }
    return true;
}

// A string for JSON. The adapter names itself, so nothing in the text is trusted: quotes and backslashes are escaped,
// and anything but plain ASCII becomes '?'.
static void pc_adapter_print_json_text(const char *text)
{
    putchar('"');
    for (; *text != '\0'; text++) {
        if (*text == '"' || *text == '\\') {
            putchar('\\');
        }
        putchar(*text >= ' ' && *text <= '~' ? *text : '?');
    }
    putchar('"');
}

static bool pc_adapter_print_json(const pc_adapter_found_t *found, void *context)
{
    (void)context;
    if (pc_adapter_model_is_supported(found->vendor_id, found->product_id)) {
        printf("{\"device_id\":");
        pc_adapter_print_json_text(found->path);
        printf(",\"description\":");
        pc_adapter_print_json_text(found->product[0] ? found->product : "Bluetooth adapter");
        printf(",\"driver\":");
        pc_adapter_print_json_text(found->driver);
        printf(",\"path\":");
        pc_adapter_print_json_text(found->path);
        printf(",\"vid\":%u,\"pid\":%u}\n", found->vendor_id, found->product_id);
    }
    return true;
}

// =============================================================================
// Public API
// =============================================================================

int pc_adapter_list(void)
{
    int count = 0;
    pc_adapter_each(&pc_adapter_print_one, &count);
    return count;
}

void pc_adapter_list_json(void)
{
    pc_adapter_each(&pc_adapter_print_json, NULL);
    printf("{\"ok\":true}\n");
}

pc_adapter_status_t pc_adapter_check(const char *path)
{
    pc_adapter_wanted_t wanted = {.path = path, .status = PC_ADAPTER_NOT_FOUND};
    pc_adapter_each(&pc_adapter_check_one, &wanted);
    return wanted.status;
}

bool pc_adapter_present(const char *path)
{
    // Asked every few seconds: first where it was last time, and only if it
    // isn't there (gone, or the bus has another number) at every device.
    pc_adapter_found_t found;
    if (pc_adapter_describe(pc_adapter_last_name, &found) && strcasecmp(found.path, path) == 0) {
        return true;
    }
    return pc_adapter_check(path) != PC_ADAPTER_NOT_FOUND;
}

void pc_adapter_allow_only(const char *path)
{
    snprintf(pc_adapter_allowed_path, sizeof pc_adapter_allowed_path, "%s", path);
}

bool pc_adapter_path_allowed(const char *path)
{
    return pc_adapter_allowed_path[0] != '\0' && strcasecmp(path, pc_adapter_allowed_path) == 0;
}

bool pc_adapter_place_allowed(int bus, const uint8_t *ports, int port_count)
{
    char name[64];
    int  length = snprintf(name, sizeof name, "%d-", bus);
    for (int i = 0; i < port_count && length < (int)sizeof name; i++) {
        length += snprintf(name + length, sizeof name - (size_t)length, i == 0 ? "%u" : ".%u", ports[i]);
    }
    pc_adapter_found_t found;
    return port_count > 0 && length < (int)sizeof name && pc_adapter_describe(name, &found) &&
           pc_adapter_model_is_supported(found.vendor_id, found.product_id) && pc_adapter_path_allowed(found.path);
}
