// vpp.hpp - reads Volition packages (.vpp_xbox2, version 3), standard library only.
//
// Layout, all big-endian:
//   0x000  magic 0x51890ACE, version 3
//   0x14C  flags (1 compressed, 2 condensed), then 0
//   0x154  entry count, package size, index size, names size, data size,
//          compressed data size (0xFFFFFFFF when not compressed)
//   0x800  index: 28-byte entries {name offset, 0, data offset, hash, size,
//          compressed size, 0}
// then the name table (NUL-terminated names), then the data, each starting
// on the next 2 KiB boundary.
//
// How entries are stored depends on the flags:
//   none        each entry at its data offset
//   compressed  each entry its own zlib stream, one after another in index
//               order, each on a 2 KiB boundary
//   condensed   (with compressed) the whole data section is one zlib stream;
//               entries are at their data offsets within it
#pragma once

#include <cstdint>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

namespace vpp {

struct Entry {
    std::string name;
    uint32_t offset = 0;           // in the (uncompressed) data section
    uint32_t size = 0;
    uint32_t compressed_size = 0;  // equal to size when not compressed
    uint64_t stored_at = 0;        // file offset of a compressed entry's stream
};

class Package {
public:
    // Reads the header, index and names. Returns false with `error` set if
    // the file is not a version 3 package or its tables are inconsistent.
    bool open(const std::filesystem::path& path, std::string& error);

    const std::vector<Entry>& entries() const { return entries_; }
    bool compressed() const { return (flags_ & kCompressed) != 0; }
    bool condensed() const { return (flags_ & kCondensed) != 0; }

    // Reads entry `index`, inflating it if need be.
    bool read(size_t index, std::vector<uint8_t>& out, std::string& error);

private:
    static constexpr uint32_t kCompressed = 1;
    static constexpr uint32_t kCondensed = 2;

    bool read_at(uint64_t offset, size_t size, std::vector<uint8_t>& out, std::string& error);

    std::ifstream file_;
    uint64_t file_size_ = 0;
    uint32_t flags_ = 0;
    uint64_t data_start_ = 0;
    uint32_t data_size_ = 0;
    uint32_t compressed_size_ = 0;
    std::vector<Entry> entries_;
    std::vector<uint8_t> condensed_data_;  // the inflated data section, read on first use
};

}  // namespace vpp
