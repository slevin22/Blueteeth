# =============================================================================
# Blueteeth node firmware for the ESP32 (docs/esp32.md, "The port")
# =============================================================================
#
# The node's shared sources (../src) with ESP32 versions of the Pico-specific
# parts (main/). Original ESP32 only: the node needs Bluetooth Classic.
#
# Build with ESP-IDF v5.5 (its "ESP-IDF PowerShell" or after export.ps1), with
# the build folder outside this synced tree:
#   cd firmware/esp32
#   idf.py -B $env:USERPROFILE\.cache\blueteeth\esp32-atom_u build
#   idf.py -B $env:USERPROFILE\.cache\blueteeth\esp32-atom_u -p COMn -b 115200 flash
#
# Board: -DBLUETEETH_ESP32_BOARD=<name> (main/boards.h); only atom_u for now.

cmake_minimum_required(VERSION 3.16)

set(BLUETEETH_ESP32_BOARD atom_u CACHE STRING "ESP32 board (main/boards.h)")
set(BLUETEETH_ESP32_BOARDS atom_u)
# A debugging build: every Bluetooth message to and from the radio in the
# node's log (docs/esp32.md). Off for releases.
option(BLUETEETH_HCI_TRACE "Log HCI traffic (not advertising reports)" OFF)
if(NOT BLUETEETH_ESP32_BOARD IN_LIST BLUETEETH_ESP32_BOARDS)
    message(FATAL_ERROR "BLUETEETH_ESP32_BOARD must be one of: ${BLUETEETH_ESP32_BOARDS}")
endif()

# The version is the Pico build's, so every node of a release runs the same.
file(READ "${CMAKE_CURRENT_LIST_DIR}/../CMakeLists.txt" BLUETEETH_PICO_CMAKE)
# Configure again when it changes, so a version bump reaches this build.
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_LIST_DIR}/../CMakeLists.txt")
foreach(part MAJOR MINOR PATCH)
    string(REGEX MATCH "set\\(BLUETEETH_VERSION_${part} ([0-9]+)\\)" _ "${BLUETEETH_PICO_CMAKE}")
    set(number "${CMAKE_MATCH_1}") # before if(): its MATCHES would clear it
    if(NOT number MATCHES "^[0-9]+$")
        message(FATAL_ERROR "BLUETEETH_VERSION_${part} not found in ../CMakeLists.txt")
    endif()
    set(BLUETEETH_VERSION_${part} ${number} CACHE INTERNAL "")
endforeach()
set(BLUETEETH_VERSION "${BLUETEETH_VERSION_MAJOR}.${BLUETEETH_VERSION_MINOR}.${BLUETEETH_VERSION_PATCH}")
# The app description's version: the service reads it from the image.
set(PROJECT_VER "${BLUETEETH_VERSION}")

# -----------------------------------------------------------------------------
# BTstack: the Pico SDK's copy (the version the other nodes run), made into an
# ESP-IDF component in the build folder, as BTstack's own
# port/esp32/integrate_btstack.py does, without writing into ESP-IDF. Two
# changes: Blueteeth's btstack_config.h, and the run loop takes lwIP's core lock
# while it works (main/big_lock.c), so BTstack and lwIP never run at once:
# the single loop the shared code was written for on the Pico.
# -----------------------------------------------------------------------------
if(DEFINED ENV{PICO_SDK_PATH})
    file(TO_CMAKE_PATH "$ENV{PICO_SDK_PATH}/lib/btstack" BLUETEETH_BTSTACK)
elseif(DEFINED ENV{USERPROFILE})
    file(TO_CMAKE_PATH "$ENV{USERPROFILE}/.pico-sdk/sdk/2.2.0/lib/btstack" BLUETEETH_BTSTACK)
else()
    set(BLUETEETH_BTSTACK "$ENV{HOME}/.pico-sdk/sdk/2.2.0/lib/btstack")
endif()
if(NOT EXISTS "${BLUETEETH_BTSTACK}/port/esp32/components/btstack/CMakeLists.txt")
    message(FATAL_ERROR "BTstack's ESP32 port not found at ${BLUETEETH_BTSTACK}: set PICO_SDK_PATH")
endif()

set(BLUETEETH_BTSTACK_COMPONENT "${CMAKE_BINARY_DIR}/components/btstack")
if(NOT EXISTS "${BLUETEETH_BTSTACK_COMPONENT}/src/btstack.h")
    message(STATUS "Copying BTstack from ${BLUETEETH_BTSTACK}")
    file(COPY "${BLUETEETH_BTSTACK}/port/esp32/components/btstack/"
         DESTINATION "${BLUETEETH_BTSTACK_COMPONENT}")
    foreach(dir src 3rd-party/bluedroid 3rd-party/hxcmod-player 3rd-party/lwip/dhcp-server
                3rd-party/lc3-google 3rd-party/md5 3rd-party/micro-ecc 3rd-party/yxml
                3rd-party/rijndael platform/freertos platform/lwip)
        file(COPY "${BLUETEETH_BTSTACK}/${dir}/" DESTINATION "${BLUETEETH_BTSTACK_COMPONENT}/${dir}")
    endforeach()
    foreach(name hal_time_ms.h hal_uart_dma.h hci_dump_embedded_stdout.h
                 hci_dump_embedded_stdout.c)
        file(COPY "${BLUETEETH_BTSTACK}/platform/embedded/${name}"
             DESTINATION "${BLUETEETH_BTSTACK_COMPONENT}/platform/embedded")
    endforeach()

    # The big lock around each pass of the run loop.
    set(loop "${BLUETEETH_BTSTACK_COMPONENT}/platform/freertos/btstack_run_loop_freertos.c")
    file(READ "${loop}" text)
    # (One call per change: the C text holds ";", which would split a list.)
    function(blueteeth_patch old new)
        string(FIND "${text}" "${old}" at)
        if(at EQUAL -1)
            message(FATAL_ERROR "BTstack's run loop changed; can't add the lock at: ${old}")
        endif()
        string(REPLACE "${old}" "${new}" text "${text}")
        set(text "${text}" PARENT_SCOPE)
    endfunction()
    blueteeth_patch("static void btstack_run_loop_freertos_execute(void) {"
        "void blueteeth_big_lock(void);\nvoid blueteeth_big_unlock(void);\n\nstatic void btstack_run_loop_freertos_execute(void) {")
    blueteeth_patch("    while (true) {\n\n        // process data sources"
        "    while (true) {\n        blueteeth_big_lock(); // Blueteeth: lwIP's core lock while working\n\n        // process data sources")
    blueteeth_patch("        // wait for timeout or event group/task notification"
        "        blueteeth_big_unlock(); // Blueteeth: lwIP may run while we wait\n\n        // wait for timeout or event group/task notification")
    blueteeth_patch("        if (run_loop_exit_requested) break;"
        "        if (run_loop_exit_requested) { blueteeth_big_unlock(); break; }")
    file(WRITE "${loop}" "${text}")
endif()
# The node has its own console input and printouts (main/serial_link.c).
file(REMOVE "${BLUETEETH_BTSTACK_COMPONENT}/btstack_stdio_esp32.c")
# The component builds every file in src/mesh; the node has no Mesh (and its
# configuration none of Mesh's settings). The folder stays, empty.
file(GLOB BLUETEETH_MESH_FILES "${BLUETEETH_BTSTACK_COMPONENT}/src/mesh/*")
if(BLUETEETH_MESH_FILES)
    file(REMOVE_RECURSE ${BLUETEETH_MESH_FILES})
endif()
# Blueteeth's configuration, every configure (it may change).
configure_file("${CMAKE_CURRENT_LIST_DIR}/config/btstack_config.h"
               "${BLUETEETH_BTSTACK_COMPONENT}/include/btstack_config.h" COPYONLY)
set(EXTRA_COMPONENT_DIRS "${CMAKE_BINARY_DIR}/components")

# -----------------------------------------------------------------------------
# The public key updates must be signed with (docs/ota.md §9), as the Pico
# build embeds it: generated/fw_signing_key.h.
# -----------------------------------------------------------------------------
set(BLUETEETH_SIGNING_PUBLIC_KEY "${CMAKE_CURRENT_LIST_DIR}/../signing/firmware-signing.pub"
    CACHE FILEPATH "Firmware signing public key (hex, SEC1 uncompressed)")
if(NOT EXISTS "${BLUETEETH_SIGNING_PUBLIC_KEY}")
    message(FATAL_ERROR "No firmware signing public key at ${BLUETEETH_SIGNING_PUBLIC_KEY} "
        "(see firmware/CMakeLists.txt for how to make one)")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${BLUETEETH_SIGNING_PUBLIC_KEY}")
file(STRINGS "${BLUETEETH_SIGNING_PUBLIC_KEY}" BLUETEETH_SIGNING_LINES REGEX "^[ \t]*[0-9a-fA-F]+[ \t\r]*$")
set(BLUETEETH_SIGNING_HEX "")
foreach(line IN LISTS BLUETEETH_SIGNING_LINES)
    string(STRIP "${line}" line)
    if(line)
        set(BLUETEETH_SIGNING_HEX "${line}")
        break()
    endif()
endforeach()
string(TOLOWER "${BLUETEETH_SIGNING_HEX}" BLUETEETH_SIGNING_HEX)
string(LENGTH "${BLUETEETH_SIGNING_HEX}" BLUETEETH_SIGNING_HEX_LENGTH)
if(NOT BLUETEETH_SIGNING_HEX MATCHES "^04[0-9a-f]+$" OR NOT BLUETEETH_SIGNING_HEX_LENGTH EQUAL 130)
    message(FATAL_ERROR "${BLUETEETH_SIGNING_PUBLIC_KEY} isn't a signing public key")
endif()
string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1, " BLUETEETH_SIGNING_BYTES "${BLUETEETH_SIGNING_HEX}")
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/generated/fw_signing_key.h" CONTENT
"/* Generated from @BLUETEETH_SIGNING_PUBLIC_KEY@ by CMake: don't edit. */
#ifndef FW_SIGNING_KEY_H
#define FW_SIGNING_KEY_H
#include <stdint.h>
static const uint8_t FW_SIGNING_PUBLIC_KEY[65] = {@BLUETEETH_SIGNING_BYTES@};
#endif
" @ONLY)

include($ENV{IDF_PATH}/tools/cmake/project.cmake)
# The app description's project name says which board an image is for: the
# node (main/ota_esp32.c) and the service check it before an update.
project(roambt_esp32_${BLUETEETH_ESP32_BOARD})
