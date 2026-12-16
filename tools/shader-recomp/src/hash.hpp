// hash.hpp - XXH64 (xxHash, 64-bit), which names translated shaders. The
// runtime hashes the containers the game creates the same way to find them.
#pragma once

#include <cstddef>
#include <cstdint>

uint64_t xxh64(const void* data, size_t size, uint64_t seed = 0);
