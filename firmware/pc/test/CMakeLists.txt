# Test harness for the PC node's tunnel variant: starts the node program as a child, as the service will, and
# checks its start-up exchange, its exit codes and that standard output carries frames only (pc_harness.c).
#
# From the node's build folder it is a target that is built only when asked for:
#   cmake --build <build folder> --config Release --target blueteeth-pc-harness
#
# Or alone, which needs no BTstack:
#   cmake -S firmware/pc/test -B <build folder> -G "Visual Studio 17 2022" -A x64
#   cmake --build <build folder> --config Release
cmake_minimum_required(VERSION 3.20)
project(blueteeth-pc-harness C)

set(CMAKE_C_STANDARD 11)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")

include(${CMAKE_CURRENT_LIST_DIR}/harness.cmake)
