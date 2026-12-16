// util.hpp - helpers shared by the commands.
#pragma once

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <string>
#include <vector>

// Converts a path to UTF-8 for printing, independent of C++17/C++20 u8string type.
std::string to_utf8(const std::filesystem::path& p);

std::string lower(std::string s);
bool ends_with(const std::string& s, const std::string& suffix);
bool dir_is_nonempty(const std::filesystem::path& p);

// Reads a whole file; logs an error and returns false on failure.
bool read_file(const std::filesystem::path& path, std::vector<uint8_t>& out);
// Writes a whole file, creating its directory; logs an error and returns false on failure.
bool write_file(const std::filesystem::path& path, const void* data, size_t size);
inline bool write_file(const std::filesystem::path& path, const std::string& text) {
    return write_file(path, text.data(), text.size());
}
