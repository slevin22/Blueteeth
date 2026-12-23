/*
 * Unit tests for how the PC node finds its adapter on Linux, on a made-up
 * /sys in the test's folder (PC_ADAPTER_SYSFS).
 */

#define _GNU_SOURCE
#include <dirent.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "pc_adapter.h"
#include "test_harness.h"

// =============================================================================
// Stand-ins
// =============================================================================

static int test_sweeps; // how often every USB device was looked at

DIR *test_opendir(const char *path) // pc_adapter_linux.c's opendir
{
    test_sweeps++;
    return opendir(path);
}

// =============================================================================
// Helpers
// =============================================================================

#define ADAPTER "usb-2c0a:8761-0000:00:14.0-2.3"

static void write_file(const char *folder, const char *file, const char *text)
{
    char path[256];
    snprintf(path, sizeof path, "%s/%s", folder, file);
    FILE *out = fopen(path, "w");
    CHECK(out != NULL);
    if (out != NULL) {
        fprintf(out, "%s\n", text);
        fclose(out);
    }
}

// A USB device as sysfs shows it: its folder below the controller's, and a
// link to it with the others.
static void plug_in(const char *bus, const char *name, const char *vendor, const char *product)
{
    char folder[128];
    char link[128];
    char target[160];
    snprintf(folder, sizeof folder, "0000:00:14.0/usb%s/%s", bus, name);
    snprintf(link, sizeof link, PC_ADAPTER_SYSFS "/%s", name);
    snprintf(target, sizeof target, "../%s", folder);
    CHECK(mkdir(folder, 0700) == 0);
    write_file(folder, "idVendor", vendor);
    write_file(folder, "idProduct", product);
    write_file(folder, "busnum", bus);
    write_file(folder, "devnum", "5");
    CHECK(symlink(target, link) == 0);
}

static void unplug(const char *name)
{
    char link[128];
    snprintf(link, sizeof link, PC_ADAPTER_SYSFS "/%s", name);
    CHECK(unlink(link) == 0);
}

// =============================================================================
// Tests
// =============================================================================

static void the_adapter_is_looked_for_where_it_was(void)
{
    plug_in("1", "1-1", "046d", "c52b"); // something else
    CHECK(!pc_adapter_present(ADAPTER));
    plug_in("1", "1-2.3", "2c0a", "8761");
    CHECK(pc_adapter_check(ADAPTER) != PC_ADAPTER_NOT_FOUND);
    test_sweeps = 0;
    for (int i = 0; i < 10; i++) {
        CHECK(pc_adapter_present(ADAPTER));
    }
    CHECK(test_sweeps == 0);
    CHECK(!pc_adapter_present("usb-2c0a:8761-0000:00:14.0-1")); // another one isn't there
}

static void an_adapter_that_moved_or_went_is_noticed(void)
{
    // The bus has another number after the controller starts again.
    unplug("1-2.3");
    plug_in("2", "2-2.3", "2c0a", "8761");
    CHECK(pc_adapter_present(ADAPTER));
    // Another device in its place isn't it.
    unplug("2-2.3");
    CHECK(rename("0000:00:14.0/usb2/2-2.3", "0000:00:14.0/usb2/away") == 0);
    CHECK(!pc_adapter_present(ADAPTER));
    plug_in("2", "2-2.3", "046d", "c52b");
    CHECK(!pc_adapter_present(ADAPTER));
}

int main(void)
{
    char folder[] = "pc_adapter_XXXXXX";
    CHECK(mkdtemp(folder) != NULL && chdir(folder) == 0);
    CHECK(mkdir(PC_ADAPTER_SYSFS, 0700) == 0 && mkdir("0000:00:14.0", 0700) == 0);
    CHECK(mkdir("0000:00:14.0/usb1", 0700) == 0 && mkdir("0000:00:14.0/usb2", 0700) == 0);
    RUN_TEST(the_adapter_is_looked_for_where_it_was);
    RUN_TEST(an_adapter_that_moved_or_went_is_noticed);
    return test_harness_summary();
}
