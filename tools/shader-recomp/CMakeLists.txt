cmake_minimum_required(VERSION 3.16)
project(shader-recomp LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

add_executable(shader-recomp
  src/console.cpp
  src/console.hpp
  src/inflate.cpp
  src/inflate.hpp
  src/main.cpp
  src/shader.cpp
  src/shader.hpp
  src/vpp.cpp
  src/vpp.hpp
)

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
