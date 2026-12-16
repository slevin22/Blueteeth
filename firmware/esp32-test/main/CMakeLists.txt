idf_component_register(SRCS "main.c" "serial_link.c" "status_led.c"
                       INCLUDE_DIRS "."
                       PRIV_REQUIRES btstack bt nvs_flash esp_wifi esp_netif esp_event esp_timer lwip
                                     esp_driver_uart esp_driver_rmt log)
