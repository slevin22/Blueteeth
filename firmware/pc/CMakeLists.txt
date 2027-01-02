# Blueteeth PC node, stage 1 (docs/pc-adapter-plan.md §5): the node firmware's shared Bluetooth code on Windows
# or Linux, on one named Realtek USB adapter, with a small platform layer for each.
#
# Build outside the synced folder:
#   cmake -S firmware/pc -B <build folder> -G "Visual Studio 17 2022" -A x64
#   cmake --build <build folder> --config Release
# Linux (needs libusb-1.0's development files and pkg-config):
#   cmake -S firmware/pc -B <build folder> -DCMAKE_BUILD_TYPE=Release
#   cmake --build <build folder>
#
# BTstack: the version every node is built with, fetched and checked by ../libs.cmake. It is not in the repository.
cmake_minimum_required(VERSION 3.20)
project(blueteeth-pc C)

include(${CMAKE_CURRENT_LIST_DIR}/../libs.cmake)
unset(BTSTACK_ROOT CACHE) # a build folder from before it was fetched
blueteeth_library(BTSTACK BTSTACK_ROOT)

set(CMAKE_C_STANDARD 11)
# Static C runtime: the PC needs nothing installed.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")

set(SHARED ${CMAKE_CURRENT_LIST_DIR}/../src)

if(WIN32)
    set(BTSTACK_PLATFORM_SOURCES
        ${BTSTACK_ROOT}/platform/windows/btstack_run_loop_windows.c
        ${BTSTACK_ROOT}/platform/windows/btstack_tlv_windows.c)
    set(BTSTACK_PLATFORM_INCLUDES ${BTSTACK_ROOT}/platform/windows)
    set(PLATFORM_SOURCES pc_adapter_windows.c pc_os_windows.c pc_storage_windows.c)
    set(PLATFORM_LINK_SOURCE pc_link_windows.c)
    set(OTHERS_WARNINGS /w)
    set(SHARED_WARNINGS "/W3")
    set(PC_WARNINGS "/W4;/WX")
else()
    set(BTSTACK_PLATFORM_SOURCES
        ${BTSTACK_ROOT}/platform/posix/btstack_run_loop_posix.c
        ${BTSTACK_ROOT}/platform/posix/btstack_tlv_posix.c)
    set(BTSTACK_PLATFORM_INCLUDES ${BTSTACK_ROOT}/platform/posix ${BTSTACK_ROOT}/platform/libusb)
    set(PLATFORM_SOURCES linux/pc_adapter_linux.c linux/pc_os_linux.c linux/pc_storage_linux.c)
    set(PLATFORM_LINK_SOURCE linux/pc_link_linux.c)
    set(OTHERS_WARNINGS -w)
    set(SHARED_WARNINGS "-Wall;-Wextra")
    set(PC_WARNINGS "-Wall;-Wextra;-Werror")
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(LIBUSB REQUIRED IMPORTED_TARGET libusb-1.0)
endif()

# =============================================================================
# BTstack, plus the pieces that keep bonds in the TLV file
# =============================================================================

file(GLOB BTSTACK_SOURCES
    ${BTSTACK_ROOT}/src/*.c
    ${BTSTACK_ROOT}/src/classic/*.c
    ${BTSTACK_ROOT}/src/ble/*.c)
list(REMOVE_ITEM BTSTACK_SOURCES ${BTSTACK_ROOT}/src/ble/le_device_db_memory.c)

add_library(btstack STATIC
    ${BTSTACK_SOURCES}
    ${BTSTACK_ROOT}/src/ble/gatt-service/hids_host.c
    ${BTSTACK_ROOT}/src/ble/gatt-service/device_information_service_client.c
    ${BTSTACK_ROOT}/3rd-party/micro-ecc/uECC.c
    ${BTSTACK_ROOT}/3rd-party/rijndael/rijndael.c
    ${BTSTACK_ROOT}/3rd-party/md5/md5.c
    ${BTSTACK_ROOT}/chipset/realtek/btstack_chipset_realtek.c
    ${BTSTACK_PLATFORM_SOURCES})
set(BTSTACK_INCLUDES
    ${CMAKE_CURRENT_LIST_DIR}
    ${BTSTACK_ROOT}/src
    ${BTSTACK_ROOT}/chipset/realtek
    ${BTSTACK_PLATFORM_INCLUDES}
    ${BTSTACK_ROOT}/platform/embedded
    ${BTSTACK_ROOT}/3rd-party/micro-ecc
    ${BTSTACK_ROOT}/3rd-party/rijndael
    ${BTSTACK_ROOT}/3rd-party/md5
    ${BTSTACK_ROOT}/3rd-party/bluedroid/decoder/include
    ${BTSTACK_ROOT}/3rd-party/bluedroid/encoder/include
    ${BTSTACK_ROOT}/3rd-party/lc3-google/include
    ${BTSTACK_ROOT}/3rd-party/yxml)
target_include_directories(btstack PUBLIC ${BTSTACK_INCLUDES})
target_compile_definitions(btstack PUBLIC _CRT_SECURE_NO_WARNINGS)
target_compile_options(btstack PRIVATE ${OTHERS_WARNINGS}) # someone else's code

# =============================================================================
# The node: the shared sources of the Pico M1 image (firmware/CMakeLists.txt, M1_SOURCES) without its main,
# and the platform layer in this folder
# =============================================================================

set(SHARED_SOURCES
    ${SHARED}/bond_text.c
    ${SHARED}/bonds.c
    ${SHARED}/console.c
    ${SHARED}/discovery.c
    ${SHARED}/hid_classic.c
    ${SHARED}/classic_pending.c
    ${SHARED}/hid_le.c
    ${SHARED}/out_queue.c
    ${SHARED}/hid_trace.c
    ${SHARED}/identity.c
    ${SHARED}/node_settings.c
    ${SHARED}/radio.c
    ${SHARED}/radio_counts.c
    ${SHARED}/report_log.c
    ${SHARED}/report_stats.c
    ${SHARED}/storage.c
    ${SHARED}/switch2.c)

set(PC_SOURCES
    pc_address.c
    pc_adapter.c
    pc_connect.c
    pc_hearing.c
    pc_main.c
    pc_stdin.c
    pc_trace.c
    pc_transport.c
    ${PLATFORM_SOURCES})

# The tunnel to the service (stage 2): the node's own tunnel code, with the platform's pc_link (standard input and
# output) where the Pico has its USB link. Without it the program is the stage 1 node with a console.
option(BLUETEETH_PC_TUNNEL "Build with the tunnel to the service" OFF)
if(BLUETEETH_PC_TUNNEL)
    list(APPEND SHARED_SOURCES
        ${SHARED}/tunnel_frame.c
        ${SHARED}/tunnel_msg.c
        ${SHARED}/tunnel_node.c
        ${SHARED}/radio_watch.c
        ${SHARED}/bt_capture.c
        ${SHARED}/bt_steps.c
        ${SHARED}/switch2_wake.c
        ${SHARED}/tv_node.c
        ${SHARED}/tv_report.c
        ${SHARED}/pairing.c
        ${SHARED}/room.c
        ${SHARED}/hid_kind.c
        ${SHARED}/audio.c
        ${SHARED}/audio_queue.c
        ${SHARED}/audio_watch.c)
    list(APPEND PC_SOURCES ${PLATFORM_LINK_SOURCE})
    # The firmware's version, reported to the service: one number, kept in ../CMakeLists.txt.
    file(STRINGS ${CMAKE_CURRENT_LIST_DIR}/../CMakeLists.txt VERSION_LINES REGEX "^set\\(BLUETEETH_VERSION_")
    foreach(line IN LISTS VERSION_LINES)
        if(line MATCHES "set\\((BLUETEETH_VERSION_[A-Z]+) ([0-9]+)\\)")
            set(${CMAKE_MATCH_1} ${CMAKE_MATCH_2})
        endif()
    endforeach()
endif()

add_executable(blueteeth-pc ${SHARED_SOURCES} ${PC_SOURCES})

# Warnings are errors on this folder's own sources, never on BTstack (standards §2.1; /W4 is the MSVC counterpart
# of -Wall -Wextra). The shared sources are held to the compilers they are written for (GCC, -Wall -Wextra
# -Werror, in the Pico and ESP32 builds); MSVC /W4 flags other things there, so they get /W3 and no /WX.
set_source_files_properties(${PC_SOURCES} PROPERTIES COMPILE_OPTIONS "${PC_WARNINGS}")
set_source_files_properties(${SHARED_SOURCES} PROPERTIES COMPILE_OPTIONS "${SHARED_WARNINGS}")
target_include_directories(blueteeth-pc PRIVATE ${CMAKE_CURRENT_LIST_DIR}/include ${SHARED})
target_compile_definitions(blueteeth-pc PRIVATE
    BLUETEETH_PC=1
    BLUETEETH_BOND_EXPORT=0 # keys never leave this PC's data folder
    BLUETEETH_BOARD_NAME="pc")
if(BLUETEETH_PC_TUNNEL)
    target_compile_definitions(blueteeth-pc PRIVATE
        BLUETEETH_AUDIO=1 # headphones and speakers (protocol/tunnel.md §25)
        BLUETEETH_TV=1 # a TV box's remote (§26)
        BLUETEETH_USB_LINK=1 # the tunnel code is compiled in; the link under it is pc_link_windows.c or linux/pc_link_linux.c
        BLUETEETH_VERSION_MAJOR=${BLUETEETH_VERSION_MAJOR}
        BLUETEETH_VERSION_MINOR=${BLUETEETH_VERSION_MINOR}
        BLUETEETH_VERSION_PATCH=${BLUETEETH_VERSION_PATCH})
endif()
if(WIN32)
    target_link_libraries(blueteeth-pc PRIVATE btstack setupapi winusb winmm advapi32)
else()
    target_link_libraries(blueteeth-pc PRIVATE btstack PkgConfig::LIBUSB m)
endif()

# =============================================================================
# The test harness (test/pc_harness.c), built only when asked for: --target blueteeth-pc-harness
# =============================================================================

if(WIN32)
    include(${CMAKE_CURRENT_LIST_DIR}/test/harness.cmake)
    set_target_properties(blueteeth-pc-harness PROPERTIES EXCLUDE_FROM_ALL TRUE)
endif()
