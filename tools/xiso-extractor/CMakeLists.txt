cmake_minimum_required(VERSION 3.16)
project(xiso-extractor LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

add_executable(xiso-extractor
  src/console.cpp
  src/console.hpp
  src/main.cpp
  src/xdvdfs.cpp
  src/xdvdfs.hpp
)

if(MSVC)
  target_compile_options(xiso-extractor PRIVATE /W4 /utf-8 /permissive-)
  target_compile_definitions(xiso-extractor PRIVATE UNICODE _UNICODE)
else()
  target_compile_options(xiso-extractor PRIVATE -Wall -Wextra -Wpedantic)
  # Large-file support on 32-bit Linux.
  target_compile_definitions(xiso-extractor PRIVATE _FILE_OFFSET_BITS=64)
endif()

if(MINGW)
  # wmain entry point, and a self-contained .exe without MinGW runtime DLLs.
  target_link_options(xiso-extractor PRIVATE -municode -static)
endif()
