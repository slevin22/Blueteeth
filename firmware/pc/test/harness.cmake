# The harness's target, for ../CMakeLists.txt (which leaves it out of the default build) and for CMakeLists.txt
# beside this file (the harness alone).
#
# Plain C and Windows calls: no BTstack, none of the node's code (it has its own frame reader, checked against
# protocol/vectors.txt before it is trusted).
add_executable(blueteeth-pc-harness ${CMAKE_CURRENT_LIST_DIR}/pc_harness.c)
target_compile_options(blueteeth-pc-harness PRIVATE /W4 /WX)

# Where protocol/vectors.txt is on the computer the harness was built on (--vectors says otherwise).
get_filename_component(HARNESS_VECTORS ${CMAKE_CURRENT_LIST_DIR}/../../../protocol/vectors.txt ABSOLUTE)
target_compile_definitions(blueteeth-pc-harness PRIVATE
    _CRT_SECURE_NO_WARNINGS
    HARNESS_VECTORS_FILE="${HARNESS_VECTORS}")
