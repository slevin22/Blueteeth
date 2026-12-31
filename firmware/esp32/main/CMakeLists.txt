# The node: shared sources from ../../src, and the ESP32's own parts here.
set(BLUETEETH_SRC "${CMAKE_CURRENT_LIST_DIR}/../../src")

# As the Pico node (../../CMakeLists.txt, blueteeth_m4), without the parts the
# ESP32 does its own way: main, the USB link and descriptors, Wi-Fi, updates,
# flash banks and images, resets and reading the button.
set(BLUETEETH_SHARED
    bond_text bonds console discovery hid_classic classic_pending hid_le out_queue identity
    node_settings radio report_log report_stats switch2 switch2_wake
    tunnel_frame tunnel_msg tunnel_node radio_counts radio_watch bt_capture bt_steps pairing room hid_kind
    net_link input_queue net_kx key_slots rx_buffer beacon fw_sign web_text node_page setup_net setup_password
    ota_rules storage wifi_store wifi_change bootsel)
set(BLUETEETH_SHARED_SRCS "")
foreach(name IN LISTS BLUETEETH_SHARED)
    list(APPEND BLUETEETH_SHARED_SRCS "${BLUETEETH_SRC}/${name}.c")
endforeach()

idf_component_register(
    SRCS node_main.c big_lock.c serial_link.c wifi_esp32.c ota_esp32.c resets_esp32.c
         button.c status_led.c platform.c tx_power_esp32.c ${BLUETEETH_SHARED_SRCS}
    INCLUDE_DIRS include . "${BLUETEETH_SRC}" "${CMAKE_BINARY_DIR}/generated"
    REQUIRES btstack bt nvs_flash esp_wifi esp_netif esp_event esp_timer lwip
             esp_driver_uart esp_driver_rmt esp_driver_gpio app_update esp_partition
             esp_app_format esp_coex mbedtls log efuse)

string(TOUPPER "${BLUETEETH_ESP32_BOARD}" BLUETEETH_BOARD_UPPER)
target_compile_definitions(${COMPONENT_LIB} PRIVATE
    BLUETEETH_BOARD_NAME="esp32_${BLUETEETH_ESP32_BOARD}"
    BLUETEETH_ESP32_BOARD_${BLUETEETH_BOARD_UPPER}=1
    BLUETEETH_BOND_EXPORT=0
    BLUETEETH_USB_LINK=1
    BLUETEETH_WIFI=1
    BLUETEETH_OTA=1
    BLUETEETH_ESP32=1
    BLUETEETH_TX_POWER=1
    BLUETEETH_VERSION_MAJOR=${BLUETEETH_VERSION_MAJOR}
    BLUETEETH_VERSION_MINOR=${BLUETEETH_VERSION_MINOR}
    BLUETEETH_VERSION_PATCH=${BLUETEETH_VERSION_PATCH})
if(BLUETEETH_HCI_TRACE)
    target_compile_definitions(${COMPONENT_LIB} PRIVATE BLUETEETH_HCI_TRACE=1)
endif()
# The shared code is written for the Pico's compiler settings.
target_compile_options(${COMPONENT_LIB} PRIVATE -Wno-unused-function)
