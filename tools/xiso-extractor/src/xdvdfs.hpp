// xdvdfs.hpp - minimal read-only XDVDFS (Xbox / Xbox 360 disc filesystem) reader.
//
// Supports plain "XISO" images (filesystem at offset 0) as well as full
// XGD1 / XGD2 / XGD3 disc images such as Redump dumps, where the game
// partition starts part-way into the image.
//
// No dependencies beyond the C++17 standard library.
#pragma once

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <functional>
#include <string>
#include <vector>

namespace xdvdfs {

inline constexpr uint64_t kSectorSize = 2048;
inline constexpr uint8_t kAttrDirectory = 0x10;

struct Entry {
    std::string path;  // '/'-separated path relative to the root, raw bytes from the disc
    std::string name;  // last path component, raw bytes from the disc
    uint32_t sector = 0;  // start sector, relative to the game partition
    uint32_t size = 0;    // size in bytes (files) or directory table size (dirs)
    uint8_t attributes = 0;
    int depth = 0;  // 0 for entries in the root directory

    bool is_directory() const { return (attributes & kAttrDirectory) != 0; }
};

class Image {
public:
    // Opens an image and locates the XDVDFS volume descriptor.
    bool open(const std::filesystem::path& path, std::string& error);

    const char* layout_name() const { return layout_name_; }
    uint64_t partition_offset() const { return partition_offset_; }
    uint64_t image_size() const { return image_size_; }
    uint32_t root_sector() const { return root_sector_; }
    uint32_t root_size() const { return root_size_; }
    uint64_t timestamp() const { return timestamp_; }  // Windows FILETIME

    // Walks the whole filesystem. Entries come out in pre-order (a directory
    // is always listed before its contents), sorted by name within a directory.
    bool list(std::vector<Entry>& out, std::string& error);

    // Streams a file's contents to `sink` in chunks. `sink` returns false to abort.
    using Sink = std::function<bool(const char* data, size_t len)>;
    bool read_file(const Entry& entry, const Sink& sink, std::string& error);

private:
    bool read_at(uint64_t partition_relative_offset, void* dst, size_t len);
    bool in_bounds(uint32_t sector, uint64_t size) const;
    bool walk_directory(uint32_t sector, uint32_t size, const std::string& prefix, int depth,
                        std::vector<uint32_t>& dir_stack, std::vector<Entry>& out,
                        std::string& error);

    std::ifstream file_;
    uint64_t image_size_ = 0;
    uint64_t partition_offset_ = 0;
    const char* layout_name_ = "unknown";
    uint32_t root_sector_ = 0;
    uint32_t root_size_ = 0;
    uint64_t timestamp_ = 0;
};

}  // namespace xdvdfs
