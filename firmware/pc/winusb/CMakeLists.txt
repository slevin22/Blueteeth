# blueteeth-winusb: gives the software node's adapter the WinUSB driver, and
# gives it back to Windows (docs/pc-adapter-plan.md §12). Built on libwdi
# (Pete Batard, LGPL-3.0, the library inside Zadig), which makes a
# certificate for this PC, signs the driver package with it, has Windows
# trust it and installs the driver, then deletes the certificate's private
# key so it can't sign anything else.
#
#   cmake -S firmware/pc/winusb -B <build folder> -G "Visual Studio 17 2022" -A x64
#   cmake --build <build folder> --config Release
#
# Only libwdi's INF-only path is built (no libusb0, libusbK or WDK
# co-installers): the INF here uses Windows' own winusb.inf, as Windows 8 and
# later allow.
cmake_minimum_required(VERSION 3.20)
cmake_policy(SET CMP0091 NEW)
project(blueteeth_winusb C)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "blueteeth-winusb is built with MSVC for x64 only")
endif()

# The C runtime built in: nothing else to install.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")

# libwdi 1.5.1, pinned by its commit. Not a shallow clone: CMake can't be relied
# on to fetch a bare commit hash shallowly, and a tag, which it could, can be
# moved. The release keeps this build folder, so it is cloned once.
include(FetchContent)
FetchContent_Declare(libwdi
    GIT_REPOSITORY https://github.com/pbatard/libwdi.git
    GIT_TAG        9b23b82a2dd1cbffc16d46c212f92c6bf8c0c602 # v1.5.1
    GIT_SHALLOW    FALSE)
FetchContent_MakeAvailable(libwdi) # no CMakeLists.txt there: this only fetches it
set(WDI ${libwdi_SOURCE_DIR}/libwdi)

set(GEN ${CMAKE_CURRENT_BINARY_DIR}/gen)
set(HELPER_DIR ${CMAKE_CURRENT_BINARY_DIR}/x64/Release/helper)
file(MAKE_DIRECTORY ${GEN} ${HELPER_DIR})
# libwdi's Visual Studio projects write this; the embedder includes it.
file(WRITE ${GEN}/build64.h "#define BUILD64\n")

set(WDI_DEFS _CRT_SECURE_NO_WARNINGS _WIN32 _WIN64)

# 1. libwdi's installer, which libwdi carries inside itself and runs to
#    install the driver.
add_executable(installer_x64 ${WDI}/installer.c)
# installer.c uses ssize_t, which MSVC lacks (libwdi's msvc/stdint.h had it).
target_compile_definitions(installer_x64 PRIVATE ${WDI_DEFS} ssize_t=SSIZE_T)
target_include_directories(installer_x64 PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/config ${WDI})
target_link_libraries(installer_x64 PRIVATE newdev setupapi)
set_target_properties(installer_x64 PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY_RELEASE ${HELPER_DIR}
    RUNTIME_OUTPUT_DIRECTORY_DEBUG ${HELPER_DIR})

# 2. The embedder, which turns the installer and the INF templates into
#    embedded.h. It looks for the installer under SOLUTIONDIR.
add_executable(embedder ${WDI}/embedder.c)
file(TO_NATIVE_PATH "${CMAKE_CURRENT_BINARY_DIR}" SOLUTION_NATIVE)
string(REPLACE "\\" "\\\\" SOLUTION_ESCAPED "${SOLUTION_NATIVE}")
# The embedder wants at least one file source: config/user holds only a
# README, unpacked beside the driver package (not part of it).
file(TO_NATIVE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/config/user" USER_NATIVE)
string(REPLACE "\\" "\\\\" USER_ESCAPED "${USER_NATIVE}")
target_compile_definitions(embedder PRIVATE ${WDI_DEFS} "SOLUTIONDIR=\"${SOLUTION_ESCAPED}\"" "USER_DIR=\"${USER_ESCAPED}\"")
target_include_directories(embedder PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/config ${GEN} ${WDI})

add_custom_command(
    OUTPUT ${GEN}/embedded.h
    COMMAND embedder ${GEN}/embedded.h
    WORKING_DIRECTORY ${WDI}
    DEPENDS embedder installer_x64
    COMMENT "libwdi: embedding the installer and the INF templates")

# 3. libwdi itself.
add_library(wdi STATIC
    ${WDI}/libwdi.c ${WDI}/libwdi_dlg.c ${WDI}/logging.c ${WDI}/pki.c
    ${WDI}/tokenizer.c ${WDI}/vid_data.c ${GEN}/embedded.h)
target_compile_definitions(wdi PRIVATE ${WDI_DEFS} _LIB)
target_include_directories(wdi PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/config ${GEN})
target_include_directories(wdi PUBLIC ${WDI})

# 4. Blueteeth's program.
add_executable(blueteeth-winusb winusb_main.c)
target_compile_definitions(blueteeth-winusb PRIVATE _CRT_SECURE_NO_WARNINGS UNICODE _UNICODE)
target_link_libraries(blueteeth-winusb PRIVATE wdi setupapi newdev crypt32 cfgmgr32 ole32 shell32 advapi32 user32)
target_compile_options(blueteeth-winusb PRIVATE /W4 /WX)
# The INF beside the program.
add_custom_command(TARGET blueteeth-winusb POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${CMAKE_CURRENT_SOURCE_DIR}/blueteeth-winusb.inf
        $<TARGET_FILE_DIR:blueteeth-winusb>/blueteeth-winusb.inf)
