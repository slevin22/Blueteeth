# =============================================================================
# Host unit tests for the firmware's pure modules (standards §3.5)
# =============================================================================
#
# A separate project from the firmware: it builds with the host compiler, not
# the Arm toolchain. Run with the presets in this folder.

cmake_minimum_required(VERSION 3.25)
project(roamba_firmware_tests C)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)

enable_testing()

set(FIRMWARE_SRC ${CMAKE_CURRENT_LIST_DIR}/../src)

if(MSVC)
    set(TEST_WARNINGS /W4 /WX)
else()
    set(TEST_WARNINGS -Wall -Wextra -Werror)
endif()


# =============================================================================
# Tests
# =============================================================================

add_executable(test_bond_text test_bond_text.c ${FIRMWARE_SRC}/bond_text.c)
target_include_directories(test_bond_text PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_bond_text PRIVATE ${TEST_WARNINGS})
add_test(NAME bond_text COMMAND test_bond_text)

add_executable(test_report_stats test_report_stats.c ${FIRMWARE_SRC}/report_stats.c)
target_include_directories(test_report_stats PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_report_stats PRIVATE ${TEST_WARNINGS})
add_test(NAME report_stats COMMAND test_report_stats)

add_executable(test_tunnel test_tunnel.c ${FIRMWARE_SRC}/tunnel_frame.c ${FIRMWARE_SRC}/tunnel_msg.c)
target_include_directories(test_tunnel PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_tunnel PRIVATE ${TEST_WARNINGS})
# The shared vectors, also read by the service's Rust tests.
target_compile_definitions(test_tunnel PRIVATE
    TUNNEL_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/vectors.txt"
    _CRT_SECURE_NO_WARNINGS # fopen, sscanf and strtok are fine in a test
)
add_test(NAME tunnel COMMAND test_tunnel)

add_executable(test_beacon test_beacon.c ${FIRMWARE_SRC}/beacon.c)
target_include_directories(test_beacon PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_beacon PRIVATE ${TEST_WARNINGS})
# The shared beacon vectors, also read by the service's Rust tests.
target_compile_definitions(test_beacon PRIVATE
    BEACON_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/discovery-vectors.txt"
    _CRT_SECURE_NO_WARNINGS # fopen and sscanf are fine in a test
)
add_test(NAME beacon COMMAND test_beacon)

add_executable(test_classic_pending test_classic_pending.c ${FIRMWARE_SRC}/classic_pending.c)
target_include_directories(test_classic_pending PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_classic_pending PRIVATE ${TEST_WARNINGS})
add_test(NAME classic_pending COMMAND test_classic_pending)

add_executable(test_rx_buffer test_rx_buffer.c ${FIRMWARE_SRC}/rx_buffer.c)
target_include_directories(test_rx_buffer PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_rx_buffer PRIVATE ${TEST_WARNINGS})
add_test(NAME rx_buffer COMMAND test_rx_buffer)
