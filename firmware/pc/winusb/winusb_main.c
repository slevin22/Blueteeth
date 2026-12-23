// blueteeth-winusb: gives the software node's Bluetooth adapter the WinUSB
// driver, so the node can drive it, and gives it back to Windows.
//
//   blueteeth-winusb list
//   blueteeth-winusb install   <device id> <work folder>
//   blueteeth-winusb uninstall <device id>
//
// The Blueteeth service runs it (as SYSTEM) when the owner asks in the local
// window. Every answer is one JSON object per line on stdout.
//
// install: libwdi writes blueteeth-winusb.inf (beside this program) for the
// adapter into the work folder, makes a certificate for this PC, adds it to
// the machine's Root and TrustedPublisher stores, signs the catalog with it,
// deletes the certificate's private key and installs the package. Windows'
// own winusb.sys does the work; nothing else is installed.
//
// uninstall: only when the adapter's driver is a package Blueteeth made
// (provider "Blueteeth"): removes that package, which puts Windows' own driver
// back on every device that used it, then removes the certificate from both
// stores.
//
// Only the supported adapter model is touched (firmware/pc/pc_adapter.h).
//
// Exit codes: 0 done, 1 failed, 2 usage, 3 no such adapter, 4 not ours.

#include <windows.h>
#include <initguid.h>
#include <cfgmgr32.h>
#include <newdev.h>
#include <setupapi.h>
#include <stdio.h>
#include <string.h>
#include <wincrypt.h>

#include "libwdi.h"
#include "../pc_adapter.h"

#define CERT_SUBJECT_A "Blueteeth adapter driver (this PC only)"
#define CERT_SUBJECT_W L"Blueteeth adapter driver (this PC only)"
#define PROVIDER_W     L"Blueteeth"
#define INF_NAME       "blueteeth-winusb.inf"

// GUID_DEVINTERFACE_USB_DEVICE (usbiodef.h): the interface the node opens
// (firmware/pc/pc_adapter.c), so `list` gives the path it wants.
DEFINE_GUID(USB_DEVICE_INTERFACE, 0xA5DCBF10, 0x6530, 0x11D2, 0x90, 0x1F, 0x00, 0xC0, 0x4F, 0xB9, 0x51, 0xED);

enum { EXIT_DONE = 0, EXIT_FAILED = 1, EXIT_USAGE = 2, EXIT_NO_ADAPTER = 3, EXIT_NOT_OURS = 4 };

// --- output ---------------------------------------------------------------

static void json_string(const char *s)
{
    putchar('"');
    for (; s != NULL && *s != '\0'; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') {
            printf("\\%c", c);
        } else if (c < 0x20) {
            printf("\\u%04x", c);
        } else {
            putchar(c);
        }
    }
    putchar('"');
}

static int fail(int code, const char *what, int wdi_error)
{
    printf("{\"ok\":false,\"error\":");
    json_string(what);
    if (wdi_error != 0) {
        printf(",\"detail\":");
        json_string(wdi_strerror(wdi_error));
    }
    printf("}\n");
    return code;
}

static int is_supported(const struct wdi_device_info *d)
{
    return pc_adapter_model_is_supported(d->vid, d->pid) && !d->is_composite;
}

// --- list -----------------------------------------------------------------

// The USB device interface path of the device `device_id`, as the node's
// --adapter wants it; empty if Windows has none (no driver yet).
static void interface_path(const char *device_id, char *out, DWORD out_size)
{
    out[0] = '\0';
    HDEVINFO set = SetupDiGetClassDevsA(&USB_DEVICE_INTERFACE, device_id, NULL, DIGCF_DEVICEINTERFACE | DIGCF_PRESENT);
    if (set == INVALID_HANDLE_VALUE) {
        return;
    }
    SP_DEVICE_INTERFACE_DATA data = { .cbSize = sizeof data };
    if (SetupDiEnumDeviceInterfaces(set, NULL, &USB_DEVICE_INTERFACE, 0, &data)) {
        union {
            SP_DEVICE_INTERFACE_DETAIL_DATA_A detail;
            char bytes[sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_A) + MAX_PATH];
        } buffer;
        buffer.detail.cbSize = sizeof buffer.detail;
        if (SetupDiGetDeviceInterfaceDetailA(set, &data, &buffer.detail, sizeof buffer, NULL, NULL)) {
            strncpy(out, buffer.detail.DevicePath, out_size - 1);
            out[out_size - 1] = '\0';
        }
    }
    SetupDiDestroyDeviceInfoList(set);
}

static int list_adapters(void)
{
    struct wdi_options_create_list options = { .list_all = TRUE, .list_hubs = FALSE, .trim_whitespaces = TRUE };
    struct wdi_device_info *list = NULL;
    int r = wdi_create_list(&list, &options);
    if (r != WDI_SUCCESS && r != WDI_ERROR_NO_DEVICE) {
        return fail(EXIT_FAILED, "couldn't list USB devices", r);
    }
    for (struct wdi_device_info *d = list; d != NULL; d = d->next) {
        if (!is_supported(d)) {
            continue;
        }
        printf("{\"device_id\":");
        json_string(d->device_id);
        printf(",\"description\":");
        json_string(d->desc);
        printf(",\"driver\":");
        json_string(d->driver);
        char path[MAX_PATH];
        interface_path(d->device_id, path, sizeof path);
        printf(",\"path\":");
        json_string(path);
        printf(",\"vid\":%u,\"pid\":%u}\n", d->vid, d->pid);
    }
    if (list != NULL) {
        wdi_destroy_list(list);
    }
    printf("{\"ok\":true}\n");
    return EXIT_DONE;
}

// --- install --------------------------------------------------------------

// The driver's registry key value `name`, from the device `device_id`.
static BOOL driver_value(const char *device_id, const wchar_t *name, wchar_t *out, DWORD out_chars)
{
    HDEVINFO set = SetupDiCreateDeviceInfoList(NULL, NULL);
    if (set == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    BOOL found = FALSE;
    SP_DEVINFO_DATA info = { .cbSize = sizeof info };
    if (SetupDiOpenDeviceInfoA(set, device_id, NULL, 0, &info)) {
        HKEY key = SetupDiOpenDevRegKey(set, &info, DICS_FLAG_GLOBAL, 0, DIREG_DRV, KEY_READ);
        if (key != INVALID_HANDLE_VALUE) {
            DWORD type = 0, bytes = out_chars * sizeof(wchar_t);
            if (RegQueryValueExW(key, name, NULL, &type, (BYTE *)out, &bytes) == ERROR_SUCCESS && type == REG_SZ) {
                out[out_chars - 1] = L'\0';
                found = TRUE;
            }
            RegCloseKey(key);
        }
    }
    SetupDiDestroyDeviceInfoList(set);
    return found;
}

// Whether the device's driver now comes from a package Blueteeth made.
static BOOL driver_is_ours(const char *device_id)
{
    wchar_t provider[128];
    return driver_value(device_id, L"ProviderName", provider, 128) && wcscmp(provider, PROVIDER_W) == 0;
}


static int install_driver(const char *device_id, const char *parent, const char *inf_template)
{
    // A new folder for each run: libwdi unpacks its installer there, and a
    // copy still running from an earlier try would hold the old one.
    char folder[MAX_PATH];
    snprintf(folder, sizeof folder, "%s\\%lu-%lu", parent, GetCurrentProcessId(), GetTickCount());

    struct wdi_options_create_list list_options = { .list_all = TRUE, .list_hubs = FALSE, .trim_whitespaces = TRUE };
    struct wdi_device_info *list = NULL;
    int r = wdi_create_list(&list, &list_options);
    if (r != WDI_SUCCESS) {
        return fail(r == WDI_ERROR_NO_DEVICE ? EXIT_NO_ADAPTER : EXIT_FAILED, "couldn't list USB devices", r);
    }
    struct wdi_device_info *device = NULL;
    for (struct wdi_device_info *d = list; d != NULL; d = d->next) {
        if (d->device_id != NULL && _stricmp(d->device_id, device_id) == 0) {
            device = d;
            break;
        }
    }
    if (device == NULL || !is_supported(device)) {
        wdi_destroy_list(list);
        return fail(EXIT_NO_ADAPTER, device == NULL ? "that adapter isn't plugged in" : "that USB device isn't a supported adapter", 0);
    }

    // The name Device Manager shows. libwdi owns desc and frees it with the
    // list, so put it back before then.
    char *own_desc = device->desc;
    device->desc = "Blueteeth Bluetooth adapter";

    // CDC with an external INF: libwdi needs no co-installers, the catalog
    // lists just our INF, and the INF itself uses Windows' winusb.inf.
    struct wdi_options_prepare_driver prepare = {
        .driver_type = WDI_CDC,
        .vendor_name = "Blueteeth",
        .cert_subject = "CN=" CERT_SUBJECT_A,
        .external_inf = TRUE,
    };
    r = wdi_prepare_driver(device, folder, inf_template, &prepare);
    if (r == WDI_SUCCESS) {
        struct wdi_options_install_driver install = { .pending_install_timeout = 120000 };
        r = wdi_install_driver(device, folder, INF_NAME, &install);
    }
    device->desc = own_desc;
    wdi_destroy_list(list);
    // What Windows did is what counts: libwdi can report a fault after the
    // package went in.
    if (driver_is_ours(device_id)) {
        printf("{\"ok\":true,\"driver\":\"WinUSB\"%s}\n", r == WDI_SUCCESS ? "" : ",\"warning\":\"libwdi reported a fault, but the driver is installed\"");
        return EXIT_DONE;
    }
    return fail(EXIT_FAILED, "couldn't install the driver", r == WDI_SUCCESS ? WDI_ERROR_OTHER : r);
}

// --- uninstall ------------------------------------------------------------

static int remove_certificate(const wchar_t *store_name)
{
    HCERTSTORE store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_LOCAL_MACHINE, store_name);
    if (store == NULL) {
        return 0;
    }
    int removed = 0;
    PCCERT_CONTEXT cert = NULL;
    while ((cert = CertFindCertificateInStore(store, X509_ASN_ENCODING, 0, CERT_FIND_SUBJECT_STR_W, CERT_SUBJECT_W,
                                              NULL)) != NULL) {
        // Exactly our subject, not just one containing it.
        wchar_t subject[256];
        CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, NULL, subject, 256);
        if (wcscmp(subject, CERT_SUBJECT_W) != 0 || !CertDeleteCertificateFromStore(cert)) {
            // CertDeleteCertificateFromStore frees cert even when it fails.
            break;
        }
        removed++;
    }
    CertCloseStore(store, 0);
    return removed;
}

static int uninstall_driver(const char *device_id)
{
    // Only a supported model, by its device id (USB\VID_2C0A&PID_8761\...).
    bool supported = false;
    for (size_t i = 0; i < PC_ADAPTER_MODEL_COUNT && !supported; i++) {
        char model[32];
        snprintf(model, sizeof model, "USB\\VID_%04X&PID_%04X\\", PC_ADAPTER_MODELS[i].vendor_id,
                 PC_ADAPTER_MODELS[i].product_id);
        supported = _strnicmp(device_id, model, strlen(model)) == 0;
    }
    if (!supported) {
        return fail(EXIT_NO_ADAPTER, "that USB device isn't a supported adapter", 0);
    }
    wchar_t provider[128], inf[MAX_PATH];
    if (!driver_value(device_id, L"ProviderName", provider, 128) || !driver_value(device_id, L"InfPath", inf, MAX_PATH)) {
        return fail(EXIT_NO_ADAPTER, "that adapter has no driver, or isn't known to Windows", 0);
    }
    if (wcscmp(provider, PROVIDER_W) != 0) {
        return fail(EXIT_NOT_OURS, "that adapter's driver wasn't installed by Blueteeth", 0);
    }
    wchar_t windows[MAX_PATH], path[MAX_PATH];
    if (GetWindowsDirectoryW(windows, MAX_PATH) == 0) {
        return fail(EXIT_FAILED, "couldn't find the Windows folder", 0);
    }
    _snwprintf(path, MAX_PATH, L"%s\\INF\\%s", windows, inf);
    path[MAX_PATH - 1] = L'\0';

    // Removes the package and reinstalls every device that used it with the
    // best driver left: Windows' own Bluetooth driver for the adapter.
    BOOL reboot = FALSE;
    if (!DiUninstallDriverW(NULL, path, 0, &reboot)) {
        char detail[32];
        snprintf(detail, sizeof detail, "Windows error %lu", GetLastError());
        printf("{\"ok\":false,\"error\":\"couldn't remove the driver\",\"detail\":\"%s\"}\n", detail);
        return EXIT_FAILED;
    }
    int certificates = remove_certificate(L"Root") + remove_certificate(L"TrustedPublisher");
    printf("{\"ok\":true,\"restart_needed\":%s,\"certificates_removed\":%d}\n", reboot ? "true" : "false", certificates);
    return EXIT_DONE;
}

// --- main -----------------------------------------------------------------

int main(int argc, char **argv)
{
    // libwdi logs to stderr; the service keeps that for its log.
    wdi_set_log_level(WDI_LOG_LEVEL_WARNING);

    if (argc == 2 && strcmp(argv[1], "list") == 0) {
        return list_adapters();
    }
    if (argc == 4 && strcmp(argv[1], "install") == 0) {
        // The INF template beside this program.
        char template_path[MAX_PATH];
        DWORD n = GetModuleFileNameA(NULL, template_path, MAX_PATH);
        char *slash = n > 0 && n < MAX_PATH ? strrchr(template_path, '\\') : NULL;
        if (slash == NULL || (size_t)(slash - template_path) + 1 + sizeof INF_NAME > MAX_PATH) {
            return fail(EXIT_FAILED, "couldn't find this program's folder", 0);
        }
        strcpy(slash + 1, INF_NAME);
        return install_driver(argv[2], argv[3], template_path);
    }
    if (argc == 3 && strcmp(argv[1], "uninstall") == 0) {
        return uninstall_driver(argv[2]);
    }
    fprintf(stderr, "usage: blueteeth-winusb list | install <device id> <work folder> | uninstall <device id>\n");
    return EXIT_USAGE;
}
