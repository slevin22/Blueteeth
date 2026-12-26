# =============================================================================
# The Bluetooth and network libraries, at the versions Blueteeth is built with
# =============================================================================
#
# BTstack and lwIP parse what strangers in radio range and on the network send,
# so they move on their own, not with the Pico SDK or ESP-IDF: SDK 2.2.0
# carries BTstack 501e6d2 (after 1.6.2) and plain lwIP 2.2.1. Here each is its
# newest release plus the fixes made upstream since that a node can reach, all
# unmodified upstream commits. (Not the tip of either's master: that is work
# in progress, and most of it is code a node doesn't have.)
#
# Every node's build includes this file. The first one fetches the libraries
# from their official repositories into %USERPROFILE%\.cache\blueteeth\libs (or
# ~/.cache/blueteeth/libs, or BLUETEETH_LIBS_DIR); every one checks them, by
# git's hash of the whole tree, and refuses anything else. The installed
# Pico SDK and ESP-IDF aren't changed. To fetch and check without a build:
#   cmake -P firmware/libs.cmake
#
# To move to another version: change the release and the fixes, run the line
# above, and copy the tree it reports once the result has been looked at.

include_guard(GLOBAL)

set(BLUETEETH_BTSTACK_URL https://github.com/bluekitchen/btstack.git)
set(BLUETEETH_BTSTACK_RELEASE 51e11ce3692abfe31b4ee3d66cffdeb1ae1626f2) # v1.8.3
set(BLUETEETH_BTSTACK_TREE 8f2776f1c1bb0d9bcb534c0e88356ee43b13e69f)
set(BLUETEETH_BTSTACK_FIXES
    8000a8ef611b1654c9f011bd6ed56da96f4aa481  # sdp_client: attribute values over 64 KB
    abaaff5e63dc8476f6f3506e02dc670ad040043d  # gatt_client: nested SDP descriptors
    25d3de296fb97f1d6dcc8b83820fe478c2047bb6  # hid_host: nested SDP descriptors
    9694678a3057cff8c55e138fa5bc3e703f285f42  # sdp_util: read past the end of a list
    09cd08803f83cf238cb10691cfe677b32a38d8b1  # HID parser: reserved global items
    243a9e611ad1abb65a5e55a9f644313b964eb1a5  # HID parser: signed 32-bit fields
    09cd827c3995711ce6b6306aec790c48b2a40b27  # l2cap: disconnect while still connecting
    24af56ab84093374973643715688701d93047475) # hci: read past an extended advert

set(BLUETEETH_LWIP_URL https://github.com/lwip-tcpip/lwip.git)
set(BLUETEETH_LWIP_RELEASE 77dcd25a72509eb83f72b033d219b1d40cd8eb95) # STABLE-2_2_1_RELEASE
set(BLUETEETH_LWIP_TREE f96b3449380ff04055dadd702b29bfd5b89c8f24)
set(BLUETEETH_LWIP_FIXES
    56b29f8bcfaefe2974dca67bde16cc7c391feaeb  # ip4_frag: null pointer when out of memory
    4599f551dead9eac233b91c0b9ee5879f5d0620a  # dhcp: flags left uninitialised
    3d896ba0a37ff3ce73270ca5e230707fe47f60e3  # tcp_in: read past the options
    73b45e264293d5aa441fdc3e29f8a598ccfc6499  # dhcp: read past an option (bug 68779)
    6a3a9442077b05e961e6ab42e599255d0c98af8d  # tcp_in: sequence checks in SYN_RCVD (68927)
    3b94c1abb752ae416be47452b9c8c4a62a7eba22  # tcp: segments outside the window (68900, 68925)
    777e6d40d510a3de4357a268532f6b5bcc039037  # tcp: a FIN that stops the node (68416)
    dc08cf7e71442858368fd5d87044a6e1e925a16b  # etharp: short ARP packets
    d5523bbfd1c4c3aacf6b78888a133d301120fada  # ip4: length check
    102f8ffb151e146c609d4f315dc78c587cb7ad66) # ip4: length before the UDP header

if(NOT BLUETEETH_LIBS_DIR)
    if(DEFINED ENV{BLUETEETH_LIBS_DIR})
        set(BLUETEETH_LIBS_DIR "$ENV{BLUETEETH_LIBS_DIR}")
    elseif(DEFINED ENV{USERPROFILE})
        set(BLUETEETH_LIBS_DIR "$ENV{USERPROFILE}/.cache/blueteeth/libs")
    else()
        set(BLUETEETH_LIBS_DIR "$ENV{HOME}/.cache/blueteeth/libs")
    endif()
endif()
file(TO_CMAKE_PATH "${BLUETEETH_LIBS_DIR}" BLUETEETH_LIBS_DIR)

find_program(BLUETEETH_GIT git)
if(NOT BLUETEETH_GIT)
    message(FATAL_ERROR "git is needed to fetch and check BTstack and lwIP")
endif()

# Run git in <dir>; its output in <out>. Stops the build if it fails.
function(blueteeth_git dir out)
    execute_process(COMMAND "${BLUETEETH_GIT}" -c safe.directory=* -c advice.detachedHead=false ${ARGN}
        WORKING_DIRECTORY "${dir}" RESULT_VARIABLE result OUTPUT_VARIABLE output ERROR_VARIABLE error
        OUTPUT_STRIP_TRAILING_WHITESPACE)
    if(NOT result EQUAL 0)
        list(GET ARGN 0 command)
        message(FATAL_ERROR "git ${command} failed in ${dir}:\n${error}")
    endif()
    set(${out} "${output}" PARENT_SCOPE)
endfunction()

# <change> of the library in <dir>, in src/ only (not its tests), as <file>.
function(blueteeth_library_fix dir change file)
    blueteeth_git("${dir}" _ diff --no-ext-diff --no-textconv --no-color --output=${file} ${change}^ ${change} -- src)
endfunction()

# The checked source folder of BTSTACK or LWIP, in <out>.
function(blueteeth_library name out)
    string(TOLOWER "${name}" lower)
    set(tree ${BLUETEETH_${name}_TREE})
    string(SUBSTRING ${tree} 0 12 short)
    set(dir "${BLUETEETH_LIBS_DIR}/${lower}-${short}")
    file(MAKE_DIRECTORY "${BLUETEETH_LIBS_DIR}")
    # Two builds may start at once: one fetches, the other waits for it.
    file(LOCK "${BLUETEETH_LIBS_DIR}/${lower}.lock" GUARD FUNCTION TIMEOUT 900)

    if(NOT EXISTS "${dir}/.git")
        message(STATUS "Fetching ${lower} from ${BLUETEETH_${name}_URL}")
        set(part "${dir}.part")
        file(REMOVE_RECURSE "${part}")
        file(MAKE_DIRECTORY "${part}")
        blueteeth_git("${part}" _ init -q)
        # The files as they are upstream, whatever this computer's git does.
        foreach(setting core.autocrlf=false core.eol=lf core.longpaths=true)
            string(REPLACE "=" ";" setting ${setting})
            blueteeth_git("${part}" _ config ${setting})
        endforeach()
        # Two deep: each fix and the commit it changes.
        blueteeth_git("${part}" _ fetch -q --depth 2 ${BLUETEETH_${name}_URL}
            ${BLUETEETH_${name}_RELEASE} ${BLUETEETH_${name}_FIXES})
        blueteeth_git("${part}" _ checkout -q ${BLUETEETH_${name}_RELEASE})
        foreach(fix IN LISTS BLUETEETH_${name}_FIXES)
            blueteeth_library_fix("${part}" ${fix} "${part}/.git/fix.patch")
            blueteeth_git("${part}" _ apply --index --whitespace=nowarn "${part}/.git/fix.patch")
        endforeach()
        file(RENAME "${part}" "${dir}")
    endif()

    # What git has staged is the pinned tree, and the files are what's staged,
    # with none added.
    blueteeth_git("${dir}" found write-tree)
    blueteeth_git("${dir}" changed diff --name-only)
    blueteeth_git("${dir}" added ls-files --others)
    if(NOT found STREQUAL tree OR changed OR added)
        message(FATAL_ERROR "${dir} isn't the ${lower} Blueteeth is built with (tree ${found}, not ${tree}). "
            "Delete that folder to fetch it again.\n${changed}\n${added}")
    endif()
    set(${out} "${dir}" PARENT_SCOPE)
endfunction()

# Run by itself: fetch and check both, and say where they are.
if(CMAKE_SCRIPT_MODE_FILE STREQUAL CMAKE_CURRENT_LIST_FILE)
    foreach(name BTSTACK LWIP)
        blueteeth_library(${name} dir)
        message(STATUS "${name}=${dir}")
    endforeach()
endif()
