# =============================================================================
# Roam BT node firmware
# =============================================================================
#
# Builds for the Pimoroni Pico Plus 2 W (default), the Pico 2 W and the
# Pico W (plan §2, docs/boards.md). Choose with -DPICO_BOARD=<name>; each
# board needs its own build directory. Day to day only the Pimoroni is built;
# the other two for releases.

cmake_minimum_required(VERSION 3.13)


# =============================================================================
# Board and SDK
# =============================================================================

set(PICO_BOARD pimoroni_pico_plus2_w_rp2350 CACHE STRING "Target board")
set(ROAMBT_SUPPORTED_BOARDS pimoroni_pico_plus2_w_rp2350 pico2_w pico_w)
if(NOT PICO_BOARD IN_LIST ROAMBT_SUPPORTED_BOARDS)
    message(FATAL_ERROR "PICO_BOARD must be one of: ${ROAMBT_SUPPORTED_BOARDS}")
endif()

# Must come before project(): it sets up the cross toolchain.
include(pico_sdk_import.cmake)

project(roambt_firmware C CXX ASM)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS ON)   # gnu11: the Pico SDK needs GNU extensions

pico_sdk_init()


# =============================================================================
# Options
# =============================================================================

# Debug only: BTstack's HCI dump and info log print link keys and LTKs
# (standards §1.2). Never share logs from a build with this on.
option(ROAMBT_DEBUG_HCI_DUMP "Print BTstack's HCI dump and info log (contains KEYS)" OFF)

# M1 only: the console's `export` prints keys so bonds can be copied between
# nodes by hand. Removed or gated off before M6 (standards §1.2).
option(ROAMBT_BOND_EXPORT "Allow the console's export command (prints keys)" ON)

# Directory-wide (so before the targets): btstack_config.h reads it, and the
# SDK's BTstack sources compile into each target with that header.
add_compile_definitions(ROAMBT_DEBUG_HCI_DUMP=$<BOOL:${ROAMBT_DEBUG_HCI_DUMP}>)

# Strict warnings apply to our sources only. The SDK, BTstack and TinyUSB are
# compiled into the same targets, but we can't fix their warnings
# (standards §3.1).
set(ROAMBT_WARNINGS -Wall -Wextra -Werror)


# =============================================================================
# M0: bring-up image
# =============================================================================

set(M0_SOURCES src/m0_main.c)

add_executable(roambt_m0 ${M0_SOURCES})
set_source_files_properties(${M0_SOURCES} PROPERTIES COMPILE_OPTIONS "${ROAMBT_WARNINGS}")

target_include_directories(roambt_m0 PRIVATE src config)

target_compile_definitions(roambt_m0 PRIVATE
    ROAMBT_BOARD_NAME="${PICO_BOARD}"
    # Give the owner time to open the serial terminal before the first logs.
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(roambt_m0
    pico_stdlib
    pico_unique_id
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

# Logs go to USB CDC now; UART is also on for when a Debug Probe arrives.
pico_enable_stdio_usb(roambt_m0 1)
pico_enable_stdio_uart(roambt_m0 1)

pico_add_extra_outputs(roambt_m0)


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
    src/classic_pending.c
    src/hid_le.c
    src/identity.c
    src/node_settings.c
    src/radio.c
    src/report_log.c
    src/report_stats.c
    src/switch2.c
)

add_executable(roambt_m1 ${M1_SOURCES})
set_source_files_properties(${M1_SOURCES} PROPERTIES COMPILE_OPTIONS "${ROAMBT_WARNINGS}")

target_include_directories(roambt_m1 PRIVATE src config)

target_compile_definitions(roambt_m1 PRIVATE
    ROAMBT_BOARD_NAME="${PICO_BOARD}"
    ROAMBT_BOND_EXPORT=$<BOOL:${ROAMBT_BOND_EXPORT}>
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(roambt_m1
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

pico_enable_stdio_usb(roambt_m1 1)
pico_enable_stdio_uart(roambt_m1 1)

pico_add_extra_outputs(roambt_m1)

# =============================================================================
# M4: the M1 node plus the USB tunnel (composite device: console, picotool
# reset, tunnel). TinyUSB runs on the BTstack run loop (src/usb_link.c), so
# the SDK's background USB task, descriptors and connect wait are off.
# =============================================================================

set(M4_SOURCES
    ${M1_SOURCES}
    src/bootsel.c
    src/tunnel_frame.c
    src/tunnel_msg.c
    src/tunnel_node.c
    src/pairing.c
    src/room.c
    src/hid_kind.c
    src/usb_descriptors.c
    src/usb_link.c
    src/wifi.c
    src/net_link.c
    src/net_kx.c
    src/rx_buffer.c
    src/beacon.c
    src/ota.c
    src/fw_sign.c
    src/fw_image.c
    src/flash_bank.c
    src/reset_report.c
    src/resets.c
    src/web_text.c
    src/node_page.c
    src/setup_net.c
)

add_executable(roambt_m4 ${M4_SOURCES})
set_source_files_properties(${M4_SOURCES} PROPERTIES COMPILE_OPTIONS "${ROAMBT_WARNINGS}")

# The public key updates must be signed with (docs/ota.md §9): this PC's,
# from `roambt-service --make-signing-key`, embedded as
# generated/fw_signing_key.h. Another file with -DROAMBT_SIGNING_PUBLIC_KEY.
set(ROAMBT_SIGNING_PUBLIC_KEY ${CMAKE_CURRENT_LIST_DIR}/signing/firmware-signing.pub
    CACHE FILEPATH "Firmware signing public key (hex, SEC1 uncompressed)")
if(NOT EXISTS ${ROAMBT_SIGNING_PUBLIC_KEY})
    message(FATAL_ERROR
        "No firmware signing public key at ${ROAMBT_SIGNING_PUBLIC_KEY}.\n"
        "Nodes take only updates signed by this PC (docs/ota.md §9). Make the key once, from the "
        "Roam BT checkout:\n"
        "  cd service; cargo run --release --bin roambt-service -- --make-signing-key\n"
        "It writes the private key to %LOCALAPPDATA%\\RoamBT\\signing and the public key to "
        "firmware/signing/firmware-signing.pub (commit that). Then configure again.")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${ROAMBT_SIGNING_PUBLIC_KEY})
# Only lines of hex digits: comment lines may hold ";", which would split a CMake list.
file(STRINGS ${ROAMBT_SIGNING_PUBLIC_KEY} ROAMBT_SIGNING_LINES REGEX "^[ \t]*[0-9a-fA-F]+[ \t\r]*$")
set(ROAMBT_SIGNING_HEX "")
foreach(line IN LISTS ROAMBT_SIGNING_LINES)
    string(STRIP "${line}" line)
    if(line AND NOT line MATCHES "^#")
        set(ROAMBT_SIGNING_HEX "${line}")
        break()
    endif()
endforeach()
string(TOLOWER "${ROAMBT_SIGNING_HEX}" ROAMBT_SIGNING_HEX)
if(NOT ROAMBT_SIGNING_HEX MATCHES "^04[0-9a-f]+$")
    message(FATAL_ERROR "${ROAMBT_SIGNING_PUBLIC_KEY} isn't a signing public key: expected a line "
        "of 130 hex digits starting 04 (as roambt-service --make-signing-key writes it)")
endif()
string(LENGTH "${ROAMBT_SIGNING_HEX}" ROAMBT_SIGNING_HEX_LENGTH)
if(NOT ROAMBT_SIGNING_HEX_LENGTH EQUAL 130)
    message(FATAL_ERROR "${ROAMBT_SIGNING_PUBLIC_KEY} isn't a signing public key: expected 130 hex "
        "digits, found ${ROAMBT_SIGNING_HEX_LENGTH}")
endif()
string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1, " ROAMBT_SIGNING_BYTES "${ROAMBT_SIGNING_HEX}")
file(CONFIGURE OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/generated/fw_signing_key.h CONTENT
"/* Generated from @ROAMBT_SIGNING_PUBLIC_KEY@ by CMake: don't edit. */
#ifndef FW_SIGNING_KEY_H
#define FW_SIGNING_KEY_H
#include <stdint.h>
// The public key updates must be signed with (SEC1 uncompressed).
static const uint8_t FW_SIGNING_PUBLIC_KEY[65] = {@ROAMBT_SIGNING_BYTES@};
#endif
" @ONLY)
message(STATUS "Firmware signing key: ${ROAMBT_SIGNING_PUBLIC_KEY}")

# config/usb first: its tusb_config.h replaces pico_stdio_usb's.
target_include_directories(roambt_m4 PRIVATE config/usb src config
    ${CMAKE_CURRENT_BINARY_DIR}/generated)

# The node firmware's version: reported in the tunnel's HELLO (0.4 =
# milestone M4), and kept in the image's binary info (picotool info), where
# the service reads it before sending the image as an update (docs/ota.md §5).
set(ROAMBT_VERSION_MAJOR 0)
set(ROAMBT_VERSION_MINOR 11)
set(ROAMBT_VERSION_PATCH 34)
pico_set_program_version(roambt_m4
    "${ROAMBT_VERSION_MAJOR}.${ROAMBT_VERSION_MINOR}.${ROAMBT_VERSION_PATCH}")

target_compile_definitions(roambt_m4 PRIVATE
    ROAMBT_BOARD_NAME="${PICO_BOARD}"
    ROAMBT_BOND_EXPORT=$<BOOL:${ROAMBT_BOND_EXPORT}>
    ROAMBT_USB_LINK=1
    ROAMBT_WIFI=1
    ROAMBT_OTA=1
    ROAMBT_VERSION_MAJOR=${ROAMBT_VERSION_MAJOR}
    ROAMBT_VERSION_MINOR=${ROAMBT_VERSION_MINOR}
    ROAMBT_VERSION_PATCH=${ROAMBT_VERSION_PATCH}
    PICO_STDIO_USB_ENABLE_IRQ_BACKGROUND_TASK=0
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=0
    PICO_STDIO_USB_ENABLE_RESET_VIA_VENDOR_INTERFACE=1
    PICO_STDIO_USB_RESET_INTERFACE_SUPPORT_MS_OS_20_DESCRIPTOR=0
    PICO_STDIO_USB_ENABLE_RESET_VIA_BAUD_RATE=1
)

# RP2350 boards: new images boot on trial and must confirm themselves
# (docs/ota.md). The RP2040 (Pico W) has no trial boot or partitions; it is
# updated by its USB drive only (docs/boards.md).
if(PICO_RP2350)
    target_compile_definitions(roambt_m4 PRIVATE PICO_CRT0_IMAGE_TYPE_TBYB=1)
endif()

target_link_libraries(roambt_m4
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    pico_cyw43_arch_lwip_threadsafe_background
    pico_mbedtls_crypto
    pico_mbedtls_headers
    pico_rand
    pico_flash
    hardware_flash
    boot_uf2_headers
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
    tinyusb_device
)

# BTstack's storage through Roam BT's reader, which works inside a partition
# (src/flash_bank.c).
target_link_options(roambt_m4 PRIVATE -Wl,--wrap=pico_flash_bank_instance)

pico_enable_stdio_usb(roambt_m4 1)
pico_enable_stdio_uart(roambt_m4 1)

pico_add_extra_outputs(roambt_m4)

# The partition table, installed once by USB before the first OTA-capable
# image (docs/ota.md §6): roambt_pt.uf2 beside roambt_m4.uf2. Two 4 MB
# partitions on the Pimoroni (16 MB of flash), two of 1984 KB on the Pico 2 W
# (4 MB); both leave the BTstack storage at the end of flash outside them.
# None on the Pico W (RP2040: no partitions).
if(PICO_RP2350)
    if(PICO_BOARD STREQUAL "pico2_w")
        set(ROAMBT_PARTITIONS ${CMAKE_CURRENT_LIST_DIR}/partitions-4mb.json)
    else()
        set(ROAMBT_PARTITIONS ${CMAKE_CURRENT_LIST_DIR}/partitions.json)
    endif()
    add_custom_command(
        OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/roambt_pt.uf2
        COMMAND picotool partition create ${ROAMBT_PARTITIONS}
                ${CMAKE_CURRENT_BINARY_DIR}/roambt_pt.uf2
        DEPENDS ${ROAMBT_PARTITIONS}
        COMMENT "Making the partition table roambt_pt.uf2")
    add_custom_target(roambt_pt ALL DEPENDS ${CMAKE_CURRENT_BINARY_DIR}/roambt_pt.uf2)
endif()
