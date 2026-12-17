# The node: shared sources from ../../src, and the ESP32's own parts here.
set(ROAMBT_SRC "${CMAKE_CURRENT_LIST_DIR}/../../src")

# As the Pico node (../../CMakeLists.txt, roambt_m4), without the parts the
# ESP32 does its own way: main, the USB link and descriptors, Wi-Fi, updates,
# flash banks and images, resets and the BOOTSEL button.
set(ROAMBT_SHARED
    bond_text bonds console discovery hid_classic classic_pending hid_le identity
    node_settings radio report_log report_stats switch2
    tunnel_frame tunnel_msg tunnel_node pairing room hid_kind
    net_link net_kx rx_buffer beacon fw_sign web_text node_page setup_net)
set(ROAMBT_SHARED_SRCS "")
foreach(name IN LISTS ROAMBT_SHARED)
    list(APPEND ROAMBT_SHARED_SRCS "${ROAMBT_SRC}/${name}.c")
endforeach()

idf_component_register(
    SRCS node_main.c big_lock.c serial_link.c wifi_esp32.c ota_esp32.c resets_esp32.c
         button.c status_led.c platform.c tx_power_esp32.c ${ROAMBT_SHARED_SRCS}
    INCLUDE_DIRS include . "${ROAMBT_SRC}" "${CMAKE_BINARY_DIR}/generated"
    REQUIRES btstack bt nvs_flash esp_wifi esp_netif esp_event esp_timer lwip
             esp_driver_uart esp_driver_rmt esp_driver_gpio app_update esp_partition
             esp_app_format mbedtls log efuse)

string(TOUPPER "${ROAMBT_ESP32_BOARD}" ROAMBT_BOARD_UPPER)
target_compile_definitions(${COMPONENT_LIB} PRIVATE
    ROAMBT_BOARD_NAME="esp32_${ROAMBT_ESP32_BOARD}"
    ROAMBT_ESP32_BOARD_${ROAMBT_BOARD_UPPER}=1
    ROAMBT_BOND_EXPORT=1
    ROAMBT_USB_LINK=1
    ROAMBT_WIFI=1
    ROAMBT_OTA=1
    ROAMBT_ESP32=1
    ROAMBT_TX_POWER=1
    ROAMBT_VERSION_MAJOR=${ROAMBT_VERSION_MAJOR}
    ROAMBT_VERSION_MINOR=${ROAMBT_VERSION_MINOR}
    ROAMBT_VERSION_PATCH=${ROAMBT_VERSION_PATCH})
if(ROAMBT_HCI_TRACE)
    target_compile_definitions(${COMPONENT_LIB} PRIVATE ROAMBT_HCI_TRACE=1)
endif()
# The shared code is written for the Pico's compiler settings.
target_compile_options(${COMPONENT_LIB} PRIVATE -Wno-unused-function)
