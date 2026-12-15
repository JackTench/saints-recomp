# Builds the recompiled game code (XenonRecomp's output in build/recomp/),
# with the native glue the runtime needs around it, into a static library that
# the Rust runtime links. Driven by runtime/build.rs; not meant to be
# configured by hand.
#
# Only XenonRecomp's ppc_context.h (MIT, copied into build/recomp/) and simde
# are used here: never link XenonUtils into the runtime (see
# thirdparty/XenonRecomp/VENDORED.md).
cmake_minimum_required(VERSION 3.20)
project(saints_recomp_native CXX)

# The generated code relies on Clang extensions (__builtin_assume, alias and
# weak attributes, __builtin_rotateleft64).
if(NOT CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    message(FATAL_ERROR "The recompiled code must be built with Clang (got ${CMAKE_CXX_COMPILER_ID})")
endif()

set(RECOMP_DIR "" CACHE PATH "XenonRecomp output directory (build/recomp)")
set(SIMDE_DIR "" CACHE PATH "simde include directory")
if(NOT EXISTS "${RECOMP_DIR}/ppc_func_mapping.cpp")
    message(FATAL_ERROR "No recompiled code in '${RECOMP_DIR}': run ./build.sh first")
endif()
if(NOT EXISTS "${SIMDE_DIR}/x86/avx.h")
    message(FATAL_ERROR "simde not found in '${SIMDE_DIR}'")
endif()

# CONFIGURE_DEPENDS: picks up added or removed files when the recompiler's
# output changes shape (build.rs reruns CMake whenever build/recomp/ changes).
file(GLOB RECOMP_SOURCES CONFIGURE_DEPENDS "${RECOMP_DIR}/*.cpp")

# The kernel and XAM imports the code calls: XenonRecomp declares each one in
# the shared header, as PPC_EXTERN_FUNC(__imp__Name), and leaves defining them
# to the runtime. import_stubs.cpp gives each a placeholder that stops the
# program. CMake reconfigures when the header changes, and configure_file only
# rewrites the stubs when the list does.
set(SHARED_HEADER "${RECOMP_DIR}/ppc_recomp_shared.h")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${SHARED_HEADER}")
set(IMPORT_PATTERN "^PPC_EXTERN_FUNC\\(__imp__([A-Za-z0-9_]+)\\);$")
file(STRINGS "${SHARED_HEADER}" IMPORT_LINES REGEX "${IMPORT_PATTERN}")
if(NOT IMPORT_LINES)
    message(FATAL_ERROR "No imports declared in '${SHARED_HEADER}': has XenonRecomp's output format changed?")
endif()
set(IMPORT_STUBS "")
foreach(line IN LISTS IMPORT_LINES)
    string(REGEX REPLACE "${IMPORT_PATTERN}" "\\1" name "${line}")
    string(APPEND IMPORT_STUBS "UNIMPLEMENTED_IMPORT(${name})\n")
endforeach()
set(IMPORT_STUBS_SOURCE "${CMAKE_BINARY_DIR}/generated/import_stubs.cpp")
configure_file(import_stubs.cpp.in "${IMPORT_STUBS_SOURCE}" @ONLY)

add_library(saints_recomp STATIC
    ${RECOMP_SOURCES}
    function_table.cpp
    "${IMPORT_STUBS_SOURCE}"
)

set_target_properties(saints_recomp PROPERTIES
    CXX_STANDARD 17
    CXX_STANDARD_REQUIRED ON
    CXX_EXTENSIONS OFF
    # Rust links position-independent executables by default.
    POSITION_INDEPENDENT_CODE ON
    # One fixed place for the archive, also under multi-config generators
    # (the no-op generator expression stops them adding a per-config folder).
    ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/lib$<0:>"
)

target_include_directories(saints_recomp PRIVATE "${RECOMP_DIR}" "${SIMDE_DIR}")

if(CMAKE_CXX_COMPILER_FRONTEND_VARIANT STREQUAL "MSVC")
    # clang-cl (Windows, MSVC ABI to match Rust's msvc targets). It already
    # disables strict aliasing, as MSVC does.
    target_compile_options(saints_recomp PRIVATE /arch:AVX)
    # The CRT Rust links: the release DLL runtime, in every Cargo profile.
    set_target_properties(saints_recomp PROPERTIES MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
    # MSBuild compiles one project's files one at a time unless told
    # otherwise; this whole library is one project.
    set_target_properties(saints_recomp PROPERTIES
        VS_GLOBAL_UseMultiToolTask true
        VS_GLOBAL_EnforceProcessCountAcrossBuilds true
    )
else()
    target_compile_options(saints_recomp PRIVATE
        # AVX lets simde use native instructions for the VMX code; the same
        # baseline XenonRecomp's own tests use.
        -march=sandybridge
        # Guest memory is accessed through casts of base + address at many
        # types.
        -fno-strict-aliasing
    )
endif()

# Every branch target gets a label and every function declares ea/temp locals,
# used or not.
target_compile_options(saints_recomp PRIVATE -Wno-unused-label -Wno-unused-variable)
