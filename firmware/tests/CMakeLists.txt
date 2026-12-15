# =============================================================================
# Host unit tests for the firmware's pure modules (standards §3.5)
# =============================================================================
#
# A separate project from the firmware: it builds with the host compiler, not
# the Arm toolchain. Run with the presets in this folder.

cmake_minimum_required(VERSION 3.25)
project(bt_roam_firmware_tests C)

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
