# =============================================================================
# Blueteeth node firmware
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
set(BLUETEETH_SUPPORTED_BOARDS pimoroni_pico_plus2_w_rp2350 pico2_w pico_w)
if(NOT PICO_BOARD IN_LIST BLUETEETH_SUPPORTED_BOARDS)
    message(FATAL_ERROR "PICO_BOARD must be one of: ${BLUETEETH_SUPPORTED_BOARDS}")
endif()

# BTstack and lwIP at Blueteeth's versions, not the SDK's own copies (libs.cmake).
include(libs.cmake)
blueteeth_library(BTSTACK PICO_BTSTACK_PATH)
blueteeth_library(LWIP PICO_LWIP_PATH)

# Must come before project(): it sets up the cross toolchain.
include(pico_sdk_import.cmake)

project(blueteeth_firmware C CXX ASM)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS ON)   # gnu11: the Pico SDK needs GNU extensions

pico_sdk_init()

# SDK 2.2.0 lists a file BTstack has renamed since, and lacks one it has added
# (later SDKs list them this way).
get_target_property(BLUETEETH_BLE_SOURCES pico_btstack_ble INTERFACE_SOURCES)
list(TRANSFORM BLUETEETH_BLE_SOURCES REPLACE "/hids_client\\.c$" "/hids_host.c")
list(APPEND BLUETEETH_BLE_SOURCES ${PICO_BTSTACK_PATH}/src/ble/gatt_service_client.c)
list(REMOVE_DUPLICATES BLUETEETH_BLE_SOURCES)
set_property(TARGET pico_btstack_ble PROPERTY INTERFACE_SOURCES ${BLUETEETH_BLE_SOURCES})


# =============================================================================
# Options
# =============================================================================

# Debug only: BTstack's HCI dump and info log print link keys and LTKs
# (standards §1.2). Never share logs from a build with this on.
option(BLUETEETH_DEBUG_HCI_DUMP "Print BTstack's HCI dump and info log (contains KEYS)" OFF)
option(BLUETEETH_TRACE_HID_START "Print how BLE devices' HID services are read (no keys, no values)" OFF)

# The console's `export` prints keys so bonds can be copied between nodes by
# hand (M1's test). Off: the released image has the USB console (standards §1.2).
# The presets set it too, so a build folder configured before doesn't keep ON.
option(BLUETEETH_BOND_EXPORT "Allow the console's export command (prints keys)" OFF)

# The M4 image's logs also on the UART, for a Debug Probe. Off: at 115200 baud
# a line takes milliseconds of the loop that carries input. USB logs stay on.
option(BLUETEETH_UART_LOG "Print blueteeth_m4's logs on the UART too (slows input)" OFF)

# Directory-wide (so before the targets): btstack_config.h reads it, and the
# SDK's BTstack sources compile into each target with that header.
add_compile_definitions(BLUETEETH_DEBUG_HCI_DUMP=$<BOOL:${BLUETEETH_DEBUG_HCI_DUMP}>)
add_compile_definitions(BLUETEETH_TRACE_HID_START=$<BOOL:${BLUETEETH_TRACE_HID_START}>)

# Strict warnings apply to our sources only. The SDK, BTstack and TinyUSB are
# compiled into the same targets, but we can't fix their warnings
# (standards §3.1).
set(BLUETEETH_WARNINGS -Wall -Wextra -Werror)


# =============================================================================
# M0: bring-up image
# =============================================================================

set(M0_SOURCES src/m0_main.c)

# Bring-up images: built only by name (--target blueteeth_m0); nothing ships them.
add_executable(blueteeth_m0 EXCLUDE_FROM_ALL ${M0_SOURCES})
set_source_files_properties(${M0_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")

target_include_directories(blueteeth_m0 PRIVATE src config)

target_compile_definitions(blueteeth_m0 PRIVATE
    BLUETEETH_BOARD_NAME="${PICO_BOARD}"
    # Give the owner time to open the serial terminal before the first logs.
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(blueteeth_m0
    pico_stdlib
    pico_unique_id
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

# Logs go to USB CDC now; UART is also on for when a Debug Probe arrives.
pico_enable_stdio_usb(blueteeth_m0 1)
pico_enable_stdio_uart(blueteeth_m0 1)

pico_add_extra_outputs(blueteeth_m0)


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
    src/out_queue.c
    src/hid_trace.c
    src/identity.c
    src/light.c
    src/light_plan.c
    src/node_settings.c
    src/radio.c
    src/report_log.c
    src/report_stats.c
    src/storage.c
    src/switch2.c
)

add_executable(blueteeth_m1 EXCLUDE_FROM_ALL ${M1_SOURCES}) # built by name, as M0
set_source_files_properties(${M1_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")

target_include_directories(blueteeth_m1 PRIVATE src config)

target_compile_definitions(blueteeth_m1 PRIVATE
    BLUETEETH_BOARD_NAME="${PICO_BOARD}"
    BLUETEETH_LIGHT_HW=1
    BLUETEETH_BOND_EXPORT=$<BOOL:${BLUETEETH_BOND_EXPORT}>
    PICO_STDIO_USB_CONNECT_WAIT_TIMEOUT_MS=3000
)

target_link_libraries(blueteeth_m1
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    hardware_pwm
    hardware_pio
    pico_cyw43_arch_none
    pico_btstack_cyw43
    pico_btstack_ble
    pico_btstack_classic
)

pico_enable_stdio_usb(blueteeth_m1 1)
pico_enable_stdio_uart(blueteeth_m1 1)

pico_add_extra_outputs(blueteeth_m1)

# =============================================================================
# Console test: four wired Pro Controllers for a Nintendo Switch
# (docs/console-usb-plan.md, step 1; docs/tests/console-usb.md)
# =============================================================================

# Its log needs the Pimoroni's 16 MB of flash.
if(PICO_BOARD STREQUAL pimoroni_pico_plus2_w_rp2350)
    set(CONSOLE_TEST_SOURCES
        src/console_test_main.c
        src/console_usb.c
        src/console_kinds.c
        src/console_desc.c
        src/pad_usb.c
        src/console_log.c
        src/pro_pad.c
        src/pro_rumble.c
        src/bootsel_pico.c
    )

    add_executable(blueteeth_console_test EXCLUDE_FROM_ALL ${CONSOLE_TEST_SOURCES}) # built by name, as M0
    set_source_files_properties(${CONSOLE_TEST_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")

    target_include_directories(blueteeth_console_test PRIVATE config/usb-console src config)

    target_link_libraries(blueteeth_console_test
        pico_stdlib
        pico_unique_id
        hardware_flash
        pico_cyw43_arch_none # for the LED only
        tinyusb_device
    )

    # The USB port is the controllers', so nothing is printed.
    pico_enable_stdio_usb(blueteeth_console_test 0)
    pico_enable_stdio_uart(blueteeth_console_test 0)

    pico_add_extra_outputs(blueteeth_console_test)
endif()


# =============================================================================
# M4: the M1 node plus the USB tunnel (composite device: console, picotool
# reset, tunnel). TinyUSB runs on the BTstack run loop (src/usb_link.c), so
# the SDK's background USB task, descriptors and connect wait are off.
# =============================================================================

set(M4_SOURCES
    ${M1_SOURCES}
    src/bootsel.c
    src/bootsel_pico.c
    src/tunnel_frame.c
    src/tunnel_msg.c
    src/tunnel_node.c
    src/radio_counts.c
    src/radio_watch.c
    src/bt_capture.c
    src/bt_steps.c
    src/switch2_wake.c
    src/tv_node.c
    src/tv_report.c
    src/pairing.c
    src/room.c
    src/hid_kind.c
    src/usb_descriptors.c
    src/usb_link.c
    src/wifi.c
    src/wifi_store.c
    src/wifi_change.c
    src/net_link.c
    src/input_queue.c
    src/net_kx.c
    src/key_slots.c
    src/rx_buffer.c
    src/beacon.c
    src/ota.c
    src/ota_rules.c
    src/fw_sign.c
    src/fw_image.c
    src/flash_bank.c
    src/reset_report.c
    src/resets.c
    src/web_text.c
    src/node_page.c
    src/setup_net.c
    src/setup_password.c
)

add_executable(blueteeth_m4 ${M4_SOURCES})
set_source_files_properties(${M4_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")

# The public key updates must be signed with (docs/ota.md §9): this PC's,
# from `blueteeth-service --make-signing-key`, embedded as
# generated/fw_signing_key.h. Another file with -DBLUETEETH_SIGNING_PUBLIC_KEY.
set(BLUETEETH_SIGNING_PUBLIC_KEY ${CMAKE_CURRENT_LIST_DIR}/signing/firmware-signing.pub
    CACHE FILEPATH "Firmware signing public key (hex, SEC1 uncompressed)")
if(NOT EXISTS ${BLUETEETH_SIGNING_PUBLIC_KEY})
    message(FATAL_ERROR
        "No firmware signing public key at ${BLUETEETH_SIGNING_PUBLIC_KEY}.\n"
        "Nodes take only updates signed by this PC (docs/ota.md §9). Make the key once, from the "
        "Blueteeth checkout:\n"
        "  cd service; cargo run --release --bin blueteeth-service -- --make-signing-key\n"
        "It writes the private key to %LOCALAPPDATA%\\Blueteeth\\signing and the public key to "
        "firmware/signing/firmware-signing.pub (commit that). Then configure again.")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${BLUETEETH_SIGNING_PUBLIC_KEY})
# Only lines of hex digits: comment lines may hold ";", which would split a CMake list.
file(STRINGS ${BLUETEETH_SIGNING_PUBLIC_KEY} BLUETEETH_SIGNING_LINES REGEX "^[ \t]*[0-9a-fA-F]+[ \t\r]*$")
set(BLUETEETH_SIGNING_HEX "")
foreach(line IN LISTS BLUETEETH_SIGNING_LINES)
    string(STRIP "${line}" line)
    if(line AND NOT line MATCHES "^#")
        set(BLUETEETH_SIGNING_HEX "${line}")
        break()
    endif()
endforeach()
string(TOLOWER "${BLUETEETH_SIGNING_HEX}" BLUETEETH_SIGNING_HEX)
if(NOT BLUETEETH_SIGNING_HEX MATCHES "^04[0-9a-f]+$")
    message(FATAL_ERROR "${BLUETEETH_SIGNING_PUBLIC_KEY} isn't a signing public key: expected a line "
        "of 130 hex digits starting 04 (as blueteeth-service --make-signing-key writes it)")
endif()
string(LENGTH "${BLUETEETH_SIGNING_HEX}" BLUETEETH_SIGNING_HEX_LENGTH)
if(NOT BLUETEETH_SIGNING_HEX_LENGTH EQUAL 130)
    message(FATAL_ERROR "${BLUETEETH_SIGNING_PUBLIC_KEY} isn't a signing public key: expected 130 hex "
        "digits, found ${BLUETEETH_SIGNING_HEX_LENGTH}")
endif()
string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1, " BLUETEETH_SIGNING_BYTES "${BLUETEETH_SIGNING_HEX}")
file(CONFIGURE OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/generated/fw_signing_key.h CONTENT
"/* Generated from @BLUETEETH_SIGNING_PUBLIC_KEY@ by CMake: don't edit. */
#ifndef FW_SIGNING_KEY_H
#define FW_SIGNING_KEY_H
#include <stdint.h>
// The public key updates must be signed with (SEC1 uncompressed).
static const uint8_t FW_SIGNING_PUBLIC_KEY[65] = {@BLUETEETH_SIGNING_BYTES@};
#endif
" @ONLY)
message(STATUS "Firmware signing key: ${BLUETEETH_SIGNING_PUBLIC_KEY}")

# config/usb first: its tusb_config.h replaces pico_stdio_usb's.
target_include_directories(blueteeth_m4 PRIVATE config/usb src config
    ${CMAKE_CURRENT_BINARY_DIR}/generated)

# The node firmware's version: reported in the tunnel's HELLO (0.4 =
# milestone M4), and kept in the image's binary info (picotool info), where
# the service reads it before sending the image as an update (docs/ota.md §5).
set(BLUETEETH_VERSION_MAJOR 0)
set(BLUETEETH_VERSION_MINOR 29)
set(BLUETEETH_VERSION_PATCH 0)
pico_set_program_version(blueteeth_m4
    "${BLUETEETH_VERSION_MAJOR}.${BLUETEETH_VERSION_MINOR}.${BLUETEETH_VERSION_PATCH}")

target_compile_definitions(blueteeth_m4 PRIVATE
    BLUETEETH_BOARD_NAME="${PICO_BOARD}"
    BLUETEETH_BOND_EXPORT=$<BOOL:${BLUETEETH_BOND_EXPORT}>
    BLUETEETH_USB_LINK=1
    BLUETEETH_WIFI=1
    BLUETEETH_OTA=1
    BLUETEETH_LIGHT_HW=1
    BLUETEETH_TV=1
    BLUETEETH_VERSION_MAJOR=${BLUETEETH_VERSION_MAJOR}
    BLUETEETH_VERSION_MINOR=${BLUETEETH_VERSION_MINOR}
    BLUETEETH_VERSION_PATCH=${BLUETEETH_VERSION_PATCH}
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
    target_compile_definitions(blueteeth_m4 PRIVATE PICO_CRT0_IMAGE_TYPE_TBYB=1)
endif()

# Up to four controllers on USB for a game console, when the node's setting says
# so (docs/console-usb-plan.md). Not on the Pico W: too little memory, and no
# updates over Wi-Fi, which is all that reaches such a node.
if(PICO_RP2350)
    set(CONSOLE_SOURCES src/console_node.c src/console_slots.c src/console_usb.c
        src/console_kinds.c src/console_desc.c src/pad_usb.c src/pro_pad.c src/pro_rumble.c
        src/pad_node.c src/pad_hid.c)
    set_source_files_properties(${CONSOLE_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")
    target_sources(blueteeth_m4 PRIVATE ${CONSOLE_SOURCES})
    target_compile_definitions(blueteeth_m4 PRIVATE BLUETEETH_CONSOLE_USB=1)
    # Headphones and speakers (protocol/tunnel.md §25), for the same reason.
    set(AUDIO_SOURCES src/audio.c src/audio_queue.c src/audio_watch.c)
    set_source_files_properties(${AUDIO_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")
    target_sources(blueteeth_m4 PRIVATE ${AUDIO_SOURCES})
    target_compile_definitions(blueteeth_m4 PRIVATE BLUETEETH_AUDIO=1)
    # Their microphones, with a patch for the radio (third_party/cyw43439-btpatch).
    set(MIC_SOURCES src/audio_mic.c src/audio_patch.c)
    set_source_files_properties(${MIC_SOURCES} PROPERTIES COMPILE_OPTIONS "${BLUETEETH_WARNINGS}")
    set(BTPATCH ${CMAKE_CURRENT_LIST_DIR}/third_party/cyw43439-btpatch)
    target_sources(blueteeth_m4 PRIVATE ${MIC_SOURCES} ${BTPATCH}/cyw43439_bt_sco_fix.c
        ${BTPATCH}/cyw43439_bt_sco_hci.c ${BTPATCH}/cyw43439_bt_sco_fix_cyw43.c)
    target_include_directories(blueteeth_m4 SYSTEM PRIVATE ${BTPATCH})
    target_compile_definitions(blueteeth_m4 PRIVATE BLUETEETH_MIC=1)
    # TinyUSB asks for extra drivers once, and the SDK's reset driver answers:
    # a console's node answers with its own (src/pad_usb.c).
    target_link_options(blueteeth_m4 PRIVATE -Wl,--wrap=usbd_app_driver_get_cb)
endif()

target_link_libraries(blueteeth_m4
    pico_stdlib
    pico_unique_id
    hardware_watchdog
    hardware_pwm
    hardware_pio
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

# BTstack's storage through Blueteeth's reader, which works inside a partition
# (src/flash_bank.c).
target_link_options(blueteeth_m4 PRIVATE -Wl,--wrap=pico_flash_bank_instance)

pico_enable_stdio_usb(blueteeth_m4 1)
pico_enable_stdio_uart(blueteeth_m4 ${BLUETEETH_UART_LOG})

pico_add_extra_outputs(blueteeth_m4)

# The partition table, installed once by USB before the first OTA-capable
# image (docs/ota.md §6): blueteeth_pt.uf2 beside blueteeth_m4.uf2. Two 4 MB
# partitions on the Pimoroni (16 MB of flash), two of 1984 KB on the Pico 2 W
# (4 MB); both leave the BTstack storage at the end of flash outside them.
# None on the Pico W (RP2040: no partitions).
if(PICO_RP2350)
    if(PICO_BOARD STREQUAL "pico2_w")
        set(BLUETEETH_PARTITIONS ${CMAKE_CURRENT_LIST_DIR}/partitions-4mb.json)
    else()
        set(BLUETEETH_PARTITIONS ${CMAKE_CURRENT_LIST_DIR}/partitions.json)
    endif()
    add_custom_command(
        OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/blueteeth_pt.uf2
        COMMAND picotool partition create ${BLUETEETH_PARTITIONS}
                ${CMAKE_CURRENT_BINARY_DIR}/blueteeth_pt.uf2
        DEPENDS ${BLUETEETH_PARTITIONS}
        COMMENT "Making the partition table blueteeth_pt.uf2")
    add_custom_target(blueteeth_pt ALL DEPENDS ${CMAKE_CURRENT_BINARY_DIR}/blueteeth_pt.uf2)
endif()
