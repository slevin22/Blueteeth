# =============================================================================
# Host unit tests for the firmware's pure modules (standards §3.5)
# =============================================================================
#
# A separate project from the firmware: it builds with the host compiler, not
# the Arm toolchain. Run with the presets in this folder.

cmake_minimum_required(VERSION 3.25)
project(blueteeth_firmware_tests C)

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

# The wired Pro Controller a console sees.
add_executable(test_pro_pad test_pro_pad.c ${FIRMWARE_SRC}/pro_pad.c ${FIRMWARE_SRC}/pro_rumble.c)
target_include_directories(test_pro_pad PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_pro_pad PRIVATE ${TEST_WARNINGS})
add_test(NAME pro_pad COMMAND test_pro_pad)

# What a node that is a Bluetooth controller says and hears.
add_executable(test_pad_hid test_pad_hid.c ${FIRMWARE_SRC}/pad_hid.c)
target_include_directories(test_pad_hid PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_pad_hid PRIVATE ${TEST_WARNINGS})
add_test(NAME pad_hid COMMAND test_pad_hid)

# The rumble a console sends it.
add_executable(test_pro_rumble test_pro_rumble.c ${FIRMWARE_SRC}/pro_rumble.c)
target_include_directories(test_pro_rumble PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_pro_rumble PRIVATE ${TEST_WARNINGS})
add_test(NAME pro_rumble COMMAND test_pro_rumble)

# What a console's controllers are, but for the Pro Controller.
add_executable(test_console_kinds test_console_kinds.c ${FIRMWARE_SRC}/console_kinds.c
    ${FIRMWARE_SRC}/pro_pad.c ${FIRMWARE_SRC}/pro_rumble.c)
target_include_directories(test_console_kinds PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_console_kinds PRIVATE ${TEST_WARNINGS})
add_test(NAME console_kinds COMMAND test_console_kinds)

# What a console's players hold.
add_executable(test_console_slots test_console_slots.c ${FIRMWARE_SRC}/console_slots.c
    ${FIRMWARE_SRC}/pro_pad.c ${FIRMWARE_SRC}/pro_rumble.c)
target_include_directories(test_console_slots PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_console_slots PRIVATE ${TEST_WARNINGS})
add_test(NAME console_slots COMMAND test_console_slots)

add_executable(test_light_plan test_light_plan.c ${FIRMWARE_SRC}/light_plan.c)
target_include_directories(test_light_plan PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_light_plan PRIVATE ${TEST_WARNINGS})
add_test(NAME light_plan COMMAND test_light_plan)

add_executable(test_tx_power test_tx_power.c)
target_include_directories(test_tx_power PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_tx_power PRIVATE ${TEST_WARNINGS})
add_test(NAME tx_power COMMAND test_tx_power)

add_executable(test_pc_hearing test_pc_hearing.c ${FIRMWARE_SRC}/../pc/pc_hearing.c ${FIRMWARE_SRC}/radio_counts.c)
target_include_directories(test_pc_hearing PRIVATE ${FIRMWARE_SRC} ${FIRMWARE_SRC}/../pc ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_pc_hearing PRIVATE ${TEST_WARNINGS})
add_test(NAME pc_hearing COMMAND test_pc_hearing)

add_executable(test_radio_counts test_radio_counts.c ${FIRMWARE_SRC}/radio_counts.c)
target_include_directories(test_radio_counts PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_radio_counts PRIVATE ${TEST_WARNINGS})
add_test(NAME radio_counts COMMAND test_radio_counts)

add_executable(test_bt_steps test_bt_steps.c ${FIRMWARE_SRC}/bt_steps.c)
target_include_directories(test_bt_steps PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_bt_steps PRIVATE ${TEST_WARNINGS})
add_test(NAME bt_steps COMMAND test_bt_steps)

add_executable(test_link_room test_link_room.c ${FIRMWARE_SRC}/tunnel_frame.c)
target_include_directories(test_link_room PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_link_room PRIVATE ${TEST_WARNINGS})
add_test(NAME link_room COMMAND test_link_room)

add_executable(test_radio_rest test_radio_rest.c)
target_include_directories(test_radio_rest PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_radio_rest PRIVATE ${TEST_WARNINGS})
add_test(NAME radio_rest COMMAND test_radio_rest)

add_executable(test_net_retry test_net_retry.c)
target_include_directories(test_net_retry PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_net_retry PRIVATE ${TEST_WARNINGS})
add_test(NAME net_retry COMMAND test_net_retry)

add_executable(test_name_cut test_name_cut.c)
target_include_directories(test_name_cut PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_name_cut PRIVATE ${TEST_WARNINGS})
add_test(NAME name_cut COMMAND test_name_cut)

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
    SLOT_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/slot-vectors.txt" # version 2 beacons
    _CRT_SECURE_NO_WARNINGS # fopen and sscanf are fine in a test
)
add_test(NAME beacon COMMAND test_beacon)

# Device kinds for moving by type, against the shared vectors (the service reads them too).
add_executable(test_hid_kind test_hid_kind.c ${FIRMWARE_SRC}/hid_kind.c)
target_include_directories(test_hid_kind PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_hid_kind PRIVATE ${TEST_WARNINGS})
target_compile_definitions(test_hid_kind PRIVATE
    HID_KIND_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/hid-kind-vectors.txt"
    _CRT_SECURE_NO_WARNINGS # fopen and sscanf are fine in a test
)
add_test(NAME hid_kind COMMAND test_hid_kind)

add_executable(test_classic_pending test_classic_pending.c ${FIRMWARE_SRC}/classic_pending.c)
target_include_directories(test_classic_pending PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_classic_pending PRIVATE ${TEST_WARNINGS})
add_test(NAME classic_pending COMMAND test_classic_pending)

add_executable(test_reset_report test_reset_report.c ${FIRMWARE_SRC}/reset_report.c)
target_include_directories(test_reset_report PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_reset_report PRIVATE ${TEST_WARNINGS})
add_test(NAME reset_report COMMAND test_reset_report)

add_executable(test_fw_image test_fw_image.c ${FIRMWARE_SRC}/fw_image.c)
target_include_directories(test_fw_image PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_fw_image PRIVATE ${TEST_WARNINGS})
add_test(NAME fw_image COMMAND test_fw_image)

# The node's own pages: escaping, request and form parsing, the setup token.
add_executable(test_web_text test_web_text.c ${FIRMWARE_SRC}/web_text.c)
target_include_directories(test_web_text PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_web_text PRIVATE ${TEST_WARNINGS})
target_compile_definitions(test_web_text PRIVATE _CRT_SECURE_NO_WARNINGS) # vsnprintf
add_test(NAME web_text COMMAND test_web_text)

add_executable(test_rx_buffer test_rx_buffer.c ${FIRMWARE_SRC}/rx_buffer.c)
target_include_directories(test_rx_buffer PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_rx_buffer PRIVATE ${TEST_WARNINGS})
add_test(NAME rx_buffer COMMAND test_rx_buffer)

# Input reports in batches: against the shared vector (the service's Rust
# tests read it too), and over networks that lose, delay and reorder.
add_executable(test_input_queue test_input_queue.c ${FIRMWARE_SRC}/input_queue.c)
target_include_directories(test_input_queue PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_input_queue PRIVATE ${TEST_WARNINGS})
target_compile_definitions(test_input_queue PRIVATE
    INPUT_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/input-vectors.txt"
    _CRT_SECURE_NO_WARNINGS) # fopen, sscanf and rand are fine in a test
add_test(NAME input_queue COMMAND test_input_queue)

add_executable(test_tv_report test_tv_report.c ${FIRMWARE_SRC}/tv_report.c)
target_include_directories(test_tv_report PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_tv_report PRIVATE ${TEST_WARNINGS})
add_test(NAME tv_report COMMAND test_tv_report)

add_executable(test_out_queue test_out_queue.c ${FIRMWARE_SRC}/out_queue.c)
target_include_directories(test_out_queue PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_out_queue PRIVATE ${TEST_WARNINGS})
add_test(NAME out_queue COMMAND test_out_queue)

add_executable(test_audio_queue test_audio_queue.c ${FIRMWARE_SRC}/audio_queue.c)
target_include_directories(test_audio_queue PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_audio_queue PRIVATE ${TEST_WARNINGS})
add_test(NAME audio_queue COMMAND test_audio_queue)

add_executable(test_audio_watch test_audio_watch.c ${FIRMWARE_SRC}/audio_watch.c)
target_include_directories(test_audio_watch PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_audio_watch PRIVATE ${TEST_WARNINGS})
add_test(NAME audio_watch COMMAND test_audio_watch)

# What a device sends is shown only on request. BLUETEETH_PC: the test is the
# platform that provides the screen.
add_executable(test_report_log test_report_log.c ${FIRMWARE_SRC}/report_log.c ${FIRMWARE_SRC}/report_stats.c)
target_include_directories(test_report_log PRIVATE ${CMAKE_CURRENT_LIST_DIR}/stubs ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_report_log PRIVATE ${TEST_WARNINGS})
target_compile_definitions(test_report_log PRIVATE BLUETEETH_PC=1 _CRT_SECURE_NO_WARNINGS)
add_test(NAME report_log COMMAND test_report_log)

# The status page's connections, with lwIP, BTstack and the Pico SDK as
# stand-ins (stubs/).
add_executable(test_node_page test_node_page.c ${FIRMWARE_SRC}/node_page.c
    ${FIRMWARE_SRC}/setup_password.c ${FIRMWARE_SRC}/web_text.c)
target_include_directories(test_node_page PRIVATE ${CMAKE_CURRENT_LIST_DIR}/stubs ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
target_compile_options(test_node_page PRIVATE ${TEST_WARNINGS})
target_compile_definitions(test_node_page PRIVATE _CRT_SECURE_NO_WARNINGS
    BLUETEETH_WIFI=1 BLUETEETH_USB_LINK=1
    BLUETEETH_VERSION_MAJOR=0 BLUETEETH_VERSION_MINOR=0 BLUETEETH_VERSION_PATCH=0)
add_test(NAME node_page COMMAND test_node_page)

# How the PC node finds its adapter, on a made-up /sys.
if(CMAKE_SYSTEM_NAME STREQUAL Linux)
    add_executable(test_pc_adapter test_pc_adapter.c
        ${FIRMWARE_SRC}/../pc/linux/pc_adapter_linux.c)
    set_source_files_properties(${FIRMWARE_SRC}/../pc/linux/pc_adapter_linux.c PROPERTIES
        COMPILE_DEFINITIONS "opendir=test_opendir;_GNU_SOURCE")
    target_include_directories(test_pc_adapter PRIVATE ${FIRMWARE_SRC}/../pc
        ${CMAKE_CURRENT_LIST_DIR})
    target_compile_options(test_pc_adapter PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_pc_adapter PRIVATE PC_ADAPTER_SYSFS="devices")
    add_test(NAME pc_adapter COMMAND test_pc_adapter WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR})
endif()

# fw_sign and net_kx against the shared vectors, with the Pico SDK's mbedtls
# built for the host under the firmware's own mbedtls_config.h.
if(NOT BLUETEETH_MBEDTLS_PATH)
    if(DEFINED ENV{PICO_MBEDTLS_PATH})
        set(BLUETEETH_MBEDTLS_PATH $ENV{PICO_MBEDTLS_PATH})
    elseif(DEFINED ENV{PICO_SDK_PATH})
        set(BLUETEETH_MBEDTLS_PATH $ENV{PICO_SDK_PATH}/lib/mbedtls)
    endif()
endif()
if(BLUETEETH_MBEDTLS_PATH AND EXISTS ${BLUETEETH_MBEDTLS_PATH}/library/ecdsa.c)
    set(MBEDTLS_LIBRARY ${BLUETEETH_MBEDTLS_PATH}/library)
    add_library(host_mbedtls STATIC
        ${MBEDTLS_LIBRARY}/asn1parse.c
        ${MBEDTLS_LIBRARY}/asn1write.c
        ${MBEDTLS_LIBRARY}/bignum.c
        ${MBEDTLS_LIBRARY}/bignum_core.c
        ${MBEDTLS_LIBRARY}/chacha20.c
        ${MBEDTLS_LIBRARY}/chachapoly.c
        ${MBEDTLS_LIBRARY}/constant_time.c
        ${MBEDTLS_LIBRARY}/ecdh.c
        ${MBEDTLS_LIBRARY}/ecdsa.c
        ${MBEDTLS_LIBRARY}/ecp.c
        ${MBEDTLS_LIBRARY}/ecp_curves.c
        ${MBEDTLS_LIBRARY}/md.c
        ${MBEDTLS_LIBRARY}/platform.c
        ${MBEDTLS_LIBRARY}/platform_util.c
        ${MBEDTLS_LIBRARY}/poly1305.c
        ${MBEDTLS_LIBRARY}/sha256.c)
    target_include_directories(host_mbedtls PUBLIC ${BLUETEETH_MBEDTLS_PATH}/include ${MBEDTLS_LIBRARY})
    # By full path: a bare "mbedtls_config.h" finds mbedtls's own full config
    # beside build_info.h first.
    get_filename_component(BLUETEETH_MBEDTLS_CONFIG ${FIRMWARE_SRC}/../config/mbedtls_config.h ABSOLUTE)
    target_compile_definitions(host_mbedtls PUBLIC MBEDTLS_CONFIG_FILE="${BLUETEETH_MBEDTLS_CONFIG}"
        _CRT_SECURE_NO_WARNINGS
        MBEDTLS_PLATFORM_MEMORY) # lets test_fw_sign run it out of memory

    add_executable(test_fw_sign test_fw_sign.c ${FIRMWARE_SRC}/fw_sign.c)
    target_include_directories(test_fw_sign PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_compile_options(test_fw_sign PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_fw_sign PRIVATE
        TUNNEL_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/vectors.txt")
    target_link_libraries(test_fw_sign PRIVATE host_mbedtls)
    add_test(NAME fw_sign COMMAND test_fw_sign)

    # The node's key slots: the SLOT_SET/SLOT_DISABLE rules, records and report.
    add_executable(test_key_slots test_key_slots.c ${FIRMWARE_SRC}/key_slots.c)
    target_include_directories(test_key_slots PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_compile_options(test_key_slots PRIVATE ${TEST_WARNINGS})
    target_link_libraries(test_key_slots PRIVATE host_mbedtls)
    add_test(NAME key_slots COMMAND test_key_slots)

    # Link version 2 (X25519 and the session keys) against tunnel.md §8.1,
    # also read by the service's Rust tests.
    add_executable(test_net_kx test_net_kx.c ${FIRMWARE_SRC}/net_kx.c)
    target_include_directories(test_net_kx PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_compile_options(test_net_kx PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_net_kx PRIVATE
        TUNNEL_MD_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/tunnel.md"
        SLOT_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/slot-vectors.txt" # link version 3
        DISCOVERY_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/discovery-vectors.txt"
        INPUT_VECTORS_PATH="${CMAKE_CURRENT_LIST_DIR}/../../protocol/input-vectors.txt"
        _CRT_SECURE_NO_WARNINGS) # fopen and sscanf are fine in a test
    target_link_libraries(test_net_kx PRIVATE host_mbedtls)
    add_test(NAME net_kx COMMAND test_net_kx)
else()
    message(WARNING "No mbedtls found (set BLUETEETH_MBEDTLS_PATH, PICO_MBEDTLS_PATH or "
        "PICO_SDK_PATH): the fw_sign and net_kx tests are skipped")
endif()

# The Bluetooth modules together, on a stand-in for BTstack (fake_btstack.c)
# with BTstack's own headers and bond tables: the nodes' copy (../libs.cmake).
if(NOT MSVC)
    include(${CMAKE_CURRENT_LIST_DIR}/../libs.cmake)
    blueteeth_library(BTSTACK BLUETEETH_BTSTACK_PATH)
    set(BTSTACK_PARTS # someone else's code: no warnings
        ${BLUETEETH_BTSTACK_PATH}/src/ad_parser.c
        ${BLUETEETH_BTSTACK_PATH}/src/btstack_linked_list.c
        ${BLUETEETH_BTSTACK_PATH}/src/btstack_tlv.c
        ${BLUETEETH_BTSTACK_PATH}/src/btstack_util.c
        ${BLUETEETH_BTSTACK_PATH}/src/ble/att_db.c
        ${BLUETEETH_BTSTACK_PATH}/src/ble/att_db_util.c
        ${BLUETEETH_BTSTACK_PATH}/src/ble/le_device_db_tlv.c
        ${BLUETEETH_BTSTACK_PATH}/src/classic/btstack_link_key_db_tlv.c
        ${BLUETEETH_BTSTACK_PATH}/src/classic/sdp_util.c
        ${BLUETEETH_BTSTACK_PATH}/src/classic/device_id_server.c
        ${BLUETEETH_BTSTACK_PATH}/src/classic/sdp_server.c
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/rijndael/rijndael.c)
    set_source_files_properties(${BTSTACK_PARTS} PROPERTIES COMPILE_OPTIONS -w)
    add_executable(test_bluetooth test_bluetooth.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/tv_node.c ${FIRMWARE_SRC}/tv_report.c
        ${FIRMWARE_SRC}/bonds.c
        ${FIRMWARE_SRC}/classic_pending.c
        ${FIRMWARE_SRC}/discovery.c
        ${FIRMWARE_SRC}/hid_classic.c
        ${FIRMWARE_SRC}/hid_kind.c
        ${FIRMWARE_SRC}/hid_le.c
        ${FIRMWARE_SRC}/node_settings.c
        ${FIRMWARE_SRC}/out_queue.c
        ${FIRMWARE_SRC}/pairing.c
        ${FIRMWARE_SRC}/room.c
        ${FIRMWARE_SRC}/storage.c
        ${FIRMWARE_SRC}/switch2.c
        ${FIRMWARE_SRC}/switch2_wake.c
        ${FIRMWARE_SRC}/tunnel_msg.c)
    target_include_directories(test_bluetooth PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    set(BTSTACK_TEST_INCLUDES
        ${FIRMWARE_SRC}/../config
        ${BLUETEETH_BTSTACK_PATH}/src
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/bluedroid/decoder/include
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/bluedroid/encoder/include
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/lc3-google/include
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/md5
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/micro-ecc
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/rijndael
        ${BLUETEETH_BTSTACK_PATH}/3rd-party/yxml)
    target_include_directories(test_bluetooth SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_bluetooth PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_bluetooth PRIVATE ENABLE_BLE ENABLE_CLASSIC BLUETEETH_USB_LINK=1 BLUETEETH_TV=1)
    add_test(NAME bluetooth COMMAND test_bluetooth)

    # The same with what only a PC's own adapter does: sparing the radio.
    add_executable(test_bluetooth_pc test_bluetooth.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/bonds.c
        ${FIRMWARE_SRC}/classic_pending.c
        ${FIRMWARE_SRC}/discovery.c
        ${FIRMWARE_SRC}/hid_classic.c
        ${FIRMWARE_SRC}/hid_kind.c
        ${FIRMWARE_SRC}/hid_le.c
        ${FIRMWARE_SRC}/node_settings.c
        ${FIRMWARE_SRC}/out_queue.c
        ${FIRMWARE_SRC}/pairing.c
        ${FIRMWARE_SRC}/room.c
        ${FIRMWARE_SRC}/storage.c
        ${FIRMWARE_SRC}/switch2.c
        ${FIRMWARE_SRC}/switch2_wake.c
        ${FIRMWARE_SRC}/tunnel_msg.c)
    target_include_directories(test_bluetooth_pc PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_bluetooth_pc SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_bluetooth_pc PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_bluetooth_pc PRIVATE ENABLE_BLE ENABLE_CLASSIC BLUETEETH_USB_LINK=1
        HID_LE_SPARES_RADIO=1)
    add_test(NAME bluetooth_pc COMMAND test_bluetooth_pc)

    # Headphones: the test plays them, and BTstack's A2DP and AVRCP.
    add_executable(test_audio test_audio.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/audio.c ${FIRMWARE_SRC}/audio_queue.c ${FIRMWARE_SRC}/audio_watch.c)
    target_include_directories(test_audio PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_audio SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_audio PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_audio PRIVATE ENABLE_BLE ENABLE_CLASSIC BLUETEETH_USB_LINK=1
        BLUETEETH_AUDIO=1)
    add_test(NAME audio COMMAND test_audio)

    # Their microphone: the test plays BTstack's Hands-Free Profile too.
    add_executable(test_audio_mic test_audio_mic.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/audio_mic.c)
    target_include_directories(test_audio_mic PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_audio_mic SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_audio_mic PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_audio_mic PRIVATE ENABLE_BLE ENABLE_CLASSIC BLUETEETH_USB_LINK=1
        BLUETEETH_AUDIO=1 BLUETEETH_MIC=1)
    add_test(NAME audio_mic COMMAND test_audio_mic)

    # The PC node's change of the adapter's address, with the radio switched
    # off in the middle of it.
    add_executable(test_pc_address test_pc_address.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/../pc/pc_address.c ${FIRMWARE_SRC}/storage.c)
    target_include_directories(test_pc_address PRIVATE ${FIRMWARE_SRC} ${FIRMWARE_SRC}/../pc
        ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_pc_address SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES}
        ${BLUETEETH_BTSTACK_PATH}/chipset/realtek)
    target_compile_options(test_pc_address PRIVATE ${TEST_WARNINGS})
    # _CRT_SECURE_NO_WARNINGS: clang on Windows calls fopen deprecated.
    target_compile_definitions(test_pc_address PRIVATE ENABLE_BLE ENABLE_CLASSIC
        HAVE_POSIX_FILE_IO _CRT_SECURE_NO_WARNINGS)
    file(MAKE_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/address_stock)
    add_test(NAME pc_address COMMAND test_pc_address WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR})

    # The button's presses, with the test as the button and the timer.
    add_executable(test_bootsel test_bootsel.c ${FIRMWARE_SRC}/bootsel.c)
    target_include_directories(test_bootsel PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_bootsel SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_bootsel PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_bootsel PRIVATE ENABLE_BLE ENABLE_CLASSIC BLUETEETH_USB_LINK=1
        BLUETEETH_WIFI=1 BLUETEETH_CONSOLE_USB=1)
    add_test(NAME bootsel COMMAND test_bootsel)

    # The tags in BTstack's store, and the Wi-Fi network in one of them.
    add_executable(test_storage test_storage.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/storage.c ${FIRMWARE_SRC}/wifi_store.c)
    target_include_directories(test_storage PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_storage SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_storage PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_storage PRIVATE ENABLE_BLE ENABLE_CLASSIC)
    add_test(NAME storage COMMAND test_storage)

    # A change of Wi-Fi network: tried, kept or taken back.
    add_executable(test_wifi_change test_wifi_change.c fake_btstack.c ${BTSTACK_PARTS}
        ${FIRMWARE_SRC}/storage.c ${FIRMWARE_SRC}/wifi_store.c ${FIRMWARE_SRC}/wifi_change.c)
    target_include_directories(test_wifi_change PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
    target_include_directories(test_wifi_change SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
    target_compile_options(test_wifi_change PRIVATE ${TEST_WARNINGS})
    target_compile_definitions(test_wifi_change PRIVATE ENABLE_BLE ENABLE_CLASSIC)
    add_test(NAME wifi_change COMMAND test_wifi_change)

    # The update rules on both platforms' code (stubs/ota: the Pico SDK's and
    # ESP-IDF's calls), with signatures made by the test.
    if(TARGET host_mbedtls)
        foreach(platform pico esp32)
            if(platform STREQUAL pico)
                set(OTA_SOURCES ${FIRMWARE_SRC}/ota.c ${FIRMWARE_SRC}/fw_image.c)
                set(OTA_DEFINITIONS BLUETEETH_BOARD_NAME="pico2_w" TEST_UNCHECKED_CHUNK=0)
            else()
                set(OTA_SOURCES ${FIRMWARE_SRC}/../esp32/main/ota_esp32.c)
                set(OTA_DEFINITIONS BLUETEETH_BOARD_NAME="esp32_atom_u" TEST_UNCHECKED_CHUNK=1234)
            endif()
            add_executable(test_ota_${platform} test_ota.c ${OTA_SOURCES} ${FIRMWARE_SRC}/fw_sign.c
                ${FIRMWARE_SRC}/ota_rules.c ${FIRMWARE_SRC}/storage.c)
            target_include_directories(test_ota_${platform} BEFORE PRIVATE ${CMAKE_CURRENT_LIST_DIR}/stubs/ota)
            target_include_directories(test_ota_${platform} PRIVATE ${FIRMWARE_SRC} ${CMAKE_CURRENT_LIST_DIR})
            target_include_directories(test_ota_${platform} SYSTEM PRIVATE ${BTSTACK_TEST_INCLUDES})
            target_compile_options(test_ota_${platform} PRIVATE ${TEST_WARNINGS})
            target_compile_definitions(test_ota_${platform} PRIVATE ${OTA_DEFINITIONS}
                ENABLE_BLE ENABLE_CLASSIC BLUETEETH_WIFI=1 BLUETEETH_VERSION_MAJOR=0
                BLUETEETH_VERSION_MINOR=13 BLUETEETH_VERSION_PATCH=3)
            target_link_libraries(test_ota_${platform} PRIVATE host_mbedtls)
            add_test(NAME ota_${platform} COMMAND test_ota_${platform})
        endforeach()
    endif()
else()
    message(WARNING "MSVC: the tests on BTstack's code are skipped")
endif()
