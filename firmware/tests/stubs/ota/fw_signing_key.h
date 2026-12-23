/*
 * Stand-in for the platform's header, for test_ota.c. The test provides
 * what is declared here.
 */

#ifndef TEST_STUB_OTA_FW_SIGNING_KEY_H
#define TEST_STUB_OTA_FW_SIGNING_KEY_H

#include <stdint.h>

static const uint8_t FW_SIGNING_PUBLIC_KEY[65] = {0x04}; // no key: only a slot's signs here

#endif
