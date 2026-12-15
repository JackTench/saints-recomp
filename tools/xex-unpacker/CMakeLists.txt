cmake_minimum_required(VERSION 3.16)
project(xex-unpacker LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

add_executable(xex-unpacker
  src/aes.cpp
  src/aes.hpp
  src/console.cpp
  src/console.hpp
  src/main.cpp
  src/xex.cpp
  src/xex.hpp
)

if(MSVC)
  target_compile_options(xex-unpacker PRIVATE /W4 /utf-8 /permissive-)
  target_compile_definitions(xex-unpacker PRIVATE UNICODE _UNICODE)
else()
  target_compile_options(xex-unpacker PRIVATE -Wall -Wextra -Wpedantic)
endif()

if(MINGW)
  # wmain entry point, and a self-contained .exe without MinGW runtime DLLs.
  target_link_options(xex-unpacker PRIVATE -municode -static)
endif()
