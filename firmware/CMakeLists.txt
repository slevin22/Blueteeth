# =============================================================================
# BT Roam node firmware
# =============================================================================
#
# Builds for the Pimoroni Pico Plus 2 W (default), the Pico 2 W and the
# Pico W (plan §2). Choose with -DPICO_BOARD=<name>; each board needs its own
# build directory.

cmake_minimum_required(VERSION 3.13)


# =============================================================================
# Board and SDK
# =============================================================================

set(PICO_BOARD pimoroni_pico_plus2_w_rp2350 CACHE STRING "Target board")
set(BT_ROAM_SUPPORTED_BOARDS pimoroni_pico_plus2_w_rp2350 pico2_w pico_w)
if(NOT PICO_BOARD IN_LIST BT_ROAM_SUPPORTED_BOARDS)
    message(FATAL_ERROR "PICO_BOARD must be one of: ${BT_ROAM_SUPPORTED_BOARDS}")
endif()

# Must come before project(): it sets up the cross toolchain.
include(pico_sdk_import.cmake)

project(bt_roam_firmware C CXX ASM)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS ON)   # gnu11: the Pico SDK needs GNU extensions

pico_sdk_init()


# =============================================================================
# Options
# =============================================================================

# Debug only: BTstack's HCI dump and info log print link keys and LTKs
# (standards §1.2). Never share logs from a build with this on.
option(BT_ROAM_DEBUG_HCI_DUMP "Print BTstack's HCI dump and info log (contains KEYS)" OFF)

# M1 only: the console's `export` prints keys so bonds can be copied between
# nodes by hand. Removed or gated off before M6 (standards §1.2).
option(BT_ROAM_BOND_EXPORT "Allow the console's export command (prints keys)" ON)

# Directory-wide (so before the targets): btstack_config.h reads it, and the
# SDK's BTstack sources compile into each target with that header.
add_compile_definitions(BT_ROAM_DEBUG_HCI_DUMP=$<BOOL:${BT_ROAM_DEBUG_HCI_DUMP}>)

# Strict warnings apply to our sources only. The SDK, BTstack and TinyUSB are
# compiled into the same targets, but we can't fix their warnings
# (standards §3.1).
set(BT_ROAM_WARNINGS -Wall -Wextra -Werror)


# =============================================================================
# M0: bring-up image
# =============================================================================

set(M0_SOURCES src/m0_main.c)

add_executable(bt_roam_m0 ${M0_SOURCES})
set_source_files_properties(${M0_SOURCES} PROPERTIES COMPILE_OPTIONS "${BT_ROAM_WARNINGS}")

target_include_directories(bt_roam_m0 PRIVATE src config)

target_compile_definitions(bt_roam_m0 PRIVATE
    BT_ROAM_BOARD_NAME="${PICO_BOARD}"
    # Give the owner time to open the serial terminal before the first logs.
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(bt_roam_m0
    pico_stdlib
    pico_unique_id
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

# Logs go to USB CDC now; UART is also on for when a Debug Probe arrives.
pico_enable_stdio_usb(bt_roam_m0 1)
pico_enable_stdio_uart(bt_roam_m0 1)

pico_add_extra_outputs(bt_roam_m0)


# =============================================================================
# M1: address cloning (shared identity, Classic + LE HID host, console)
# =============================================================================

set(M1_SOURCES
    src/m1_main.c
    src/bond_text.c
    src/bonds.c
    src/console.c
    src/discovery.c
    src/hid_classic.c
    src/hid_le.c
    src/identity.c
    src/report_log.c
    src/report_stats.c
)

add_executable(bt_roam_m1 ${M1_SOURCES})
set_source_files_properties(${M1_SOURCES} PROPERTIES COMPILE_OPTIONS "${BT_ROAM_WARNINGS}")

target_include_directories(bt_roam_m1 PRIVATE src config)

target_compile_definitions(bt_roam_m1 PRIVATE
    BT_ROAM_BOARD_NAME="${PICO_BOARD}"
    BT_ROAM_BOND_EXPORT=$<BOOL:${BT_ROAM_BOND_EXPORT}>
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(bt_roam_m1
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

pico_enable_stdio_usb(bt_roam_m1 1)
pico_enable_stdio_uart(bt_roam_m1 1)

pico_add_extra_outputs(bt_roam_m1)

# =============================================================================
# M4: the M1 node plus the USB tunnel (composite device: console, picotool
# reset, tunnel). TinyUSB runs on the BTstack run loop (src/usb_link.c), so
# the SDK's background USB task, descriptors and connect wait are off.
# =============================================================================

set(M4_SOURCES
    ${M1_SOURCES}
    src/usb_descriptors.c
    src/usb_link.c
)

add_executable(bt_roam_m4 ${M4_SOURCES})
set_source_files_properties(${M4_SOURCES} PROPERTIES COMPILE_OPTIONS "${BT_ROAM_WARNINGS}")

# config/usb first: its tusb_config.h replaces pico_stdio_usb's.
target_include_directories(bt_roam_m4 PRIVATE config/usb src config)

target_compile_definitions(bt_roam_m4 PRIVATE
    BT_ROAM_BOARD_NAME="${PICO_BOARD}"
    BT_ROAM_BOND_EXPORT=$<BOOL:${BT_ROAM_BOND_EXPORT}>
    BT_ROAM_USB_LINK=1
    PICO_STDIO_USB_ENABLE_IRQ_BACKGROUND_TASK=0
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=0
    PICO_STDIO_USB_ENABLE_RESET_VIA_VENDOR_INTERFACE=1
    PICO_STDIO_USB_RESET_INTERFACE_SUPPORT_MS_OS_20_DESCRIPTOR=0
    PICO_STDIO_USB_ENABLE_RESET_VIA_BAUD_RATE=1
)

target_link_libraries(bt_roam_m4
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
    tinyusb_device
)

pico_enable_stdio_usb(bt_roam_m4 1)
pico_enable_stdio_uart(bt_roam_m4 1)

pico_add_extra_outputs(bt_roam_m4)
