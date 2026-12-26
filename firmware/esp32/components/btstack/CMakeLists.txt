# BTstack as an ESP-IDF component: the parts a node uses, straight from the
# checked folder (../../../libs.cmake), with Blueteeth's btstack_config.h.
# BTstack's own component (its port/esp32) also builds its audio, Mesh, HTTP and
# console parts, which a node doesn't have.

set(root "${BLUETEETH_BTSTACK}")
set(port "${root}/port/esp32/components/btstack")
file(GLOB srcs "${root}/src/*.c" "${root}/src/classic/*.c" "${root}/src/ble/*.c")
list(REMOVE_ITEM srcs "${root}/src/ble/le_device_db_memory.c") # bonds are kept in flash

idf_component_register(
    SRCS ${srcs}
         "${root}/src/ble/gatt-service/hids_host.c"
         "${root}/src/ble/gatt-service/device_information_service_client.c"
         "${root}/3rd-party/md5/md5.c"
         "${root}/3rd-party/rijndael/rijndael.c"
         "${root}/chipset/zephyr/btstack_chipset_zephyr.c" # named by the port, never used here
         "${root}/platform/embedded/hci_dump_embedded_stdout.c"
         "${CMAKE_BINARY_DIR}/generated/btstack_run_loop_freertos.c"
         "${port}/btstack_port_esp32.c"
         "${port}/btstack_tlv_esp32.c"
         "${port}/hci_transport_esp32_vhci.c"
    INCLUDE_DIRS "${CMAKE_CURRENT_LIST_DIR}/../../config"
         "${root}/src"
         "${root}/chipset/zephyr"
         "${root}/platform/embedded"
         "${root}/platform/freertos"
         "${root}/3rd-party/bluedroid/decoder/include"
         "${root}/3rd-party/bluedroid/encoder/include"
         "${root}/3rd-party/lc3-google/include"
         "${root}/3rd-party/md5"
         "${root}/3rd-party/rijndael"
         "${root}/3rd-party/yxml"
         "${port}/include"
    PRIV_REQUIRES nvs_flash bt vfs)

# As BTstack's Kconfig would: the chip's own radio.
target_compile_definitions(${COMPONENT_LIB} PRIVATE CONFIG_BTSTACK_INTERNAL_BT=1)

# ESP-IDF's Bluetooth component has micro-ecc in it since 5.4.2 (as TinyCrypt);
# a second copy would clash.
if(CONFIG_BT_SMP_CRYPTO_STACK_TINYCRYPT)
    target_include_directories(${COMPONENT_LIB} PRIVATE "$ENV{IDF_PATH}/components/bt/common/tinycrypt/include")
else()
    target_sources(${COMPONENT_LIB} PRIVATE "${root}/3rd-party/micro-ecc/uECC.c")
    target_include_directories(${COMPONENT_LIB} PRIVATE "${root}/3rd-party/micro-ecc")
endif()
