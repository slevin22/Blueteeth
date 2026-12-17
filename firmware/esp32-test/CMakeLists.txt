# Blueteeth ESP32 test firmware (docs/esp32.md): can an original ESP32 do a
# node's Bluetooth job with Wi-Fi on? Not a node yet; a test bench.
#
# Build with ESP-IDF v5 (its "ESP-IDF PowerShell" or after export.ps1), with
# the build folder outside this synced tree (docs/esp32.md, "Running it"):
#   cd firmware/esp32-test
#   idf.py -B $env:USERPROFILE\.cache\blueteeth\esp32-test set-target esp32   (once)
#   idf.py -B $env:USERPROFILE\.cache\blueteeth\esp32-test build
#   idf.py -B $env:USERPROFILE\.cache\blueteeth\esp32-test -p COMn flash monitor
cmake_minimum_required(VERSION 3.16)

# BTstack comes from the Pico SDK, the same version the nodes run. It is
# copied into the build folder as an ESP-IDF component, as BTstack's own
# port/esp32/integrate_btstack.py does, but without writing into ESP-IDF.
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
                platform/freertos platform/lwip)
        file(COPY "${BLUETEETH_BTSTACK}/${dir}/" DESTINATION "${BLUETEETH_BTSTACK_COMPONENT}/${dir}")
    endforeach()
    foreach(name hal_time_ms.h hal_uart_dma.h hci_dump_embedded_stdout.h
                 hci_dump_embedded_stdout.c)
        file(COPY "${BLUETEETH_BTSTACK}/platform/embedded/${name}"
             DESTINATION "${BLUETEETH_BTSTACK_COMPONENT}/platform/embedded")
    endforeach()
endif()
set(EXTRA_COMPONENT_DIRS "${CMAKE_BINARY_DIR}/components")

include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(roambt_esp32_test)
