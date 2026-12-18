// libwdi's build settings for blueteeth-winusb (replaces libwdi's msvc/config.h).
// No WDK_DIR, LIBUSB0_DIR or LIBUSBK_DIR: nothing but the x64 installer and the
// INF templates is embedded. blueteeth-winusb brings its own WinUSB INF, which
// uses Windows' winusb.inf, and passes it as an external INF.
#pragma once
#define OPT_M64
// Only fills the KMDF version token of libwdi's own templates, which aren't used.
#define WDF_VER 1011
#define ENABLE_LOGGING 1
#define INCLUDE_DEBUG_LOGGING


// libwdi.c uses ssize_t, which MSVC doesn't define (libwdi's msvc/stdint.h did).
#include <BaseTsd.h>
typedef SSIZE_T ssize_t;
