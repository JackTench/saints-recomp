cmake_minimum_required(VERSION 3.16)
project(shader-recomp LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

find_package(Threads REQUIRED)

add_executable(shader-recomp
  src/bytes.hpp
  src/commands.hpp
  src/console.cpp
  src/console.hpp
  src/disasm.cpp
  src/extract.cpp
  src/hash.cpp
  src/hash.hpp
  src/hlsl.cpp
  src/hlsl.hpp
  src/inflate.cpp
  src/inflate.hpp
  src/main.cpp
  src/program.cpp
  src/program.hpp
  src/shader.cpp
  src/shader.hpp
  src/spirv.cpp
  src/translate.cpp
  src/ucode.cpp
  src/ucode.hpp
  src/util.cpp
  src/util.hpp
  src/vpp.cpp
  src/vpp.hpp
  src/xenos_hlsli.cpp
)

target_link_libraries(shader-recomp PRIVATE Threads::Threads)

if(MSVC)
  target_compile_options(shader-recomp PRIVATE /W4 /utf-8 /permissive-)
  target_compile_definitions(shader-recomp PRIVATE UNICODE _UNICODE)
else()
  target_compile_options(shader-recomp PRIVATE -Wall -Wextra -Wpedantic)
endif()

if(MINGW)
  # wmain entry point, and a self-contained .exe without MinGW runtime DLLs.
  target_link_options(shader-recomp PRIVATE -municode -static)
endif()
