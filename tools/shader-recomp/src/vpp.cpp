// vpp.cpp - see vpp.hpp.
#include "vpp.hpp"

#include "inflate.hpp"

#include <cstring>

namespace vpp {
namespace {

constexpr uint32_t kMagic = 0x51890ACE;
constexpr uint32_t kVersion = 3;
constexpr uint32_t kHeaderSize = 0x800;
constexpr uint32_t kEntrySize = 28;
constexpr uint32_t kNotCompressed = 0xFFFFFFFF;

uint64_t align(uint64_t x) { return (x + 0x7FF) & ~uint64_t{0x7FF}; }

uint32_t be32(const uint8_t* p) {
    return (uint32_t{p[0]} << 24) | (uint32_t{p[1]} << 16) | (uint32_t{p[2]} << 8) | p[3];
}

}  // namespace

bool Package::read_at(uint64_t offset, size_t size, std::vector<uint8_t>& out, std::string& error) {
    if (offset > file_size_ || size > file_size_ - offset) {
        error = "data runs past the end of the package";
        return false;
    }
    out.resize(size);
    file_.clear();
    file_.seekg(static_cast<std::streamoff>(offset));
    file_.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(size));
    if (!file_) {
        error = "read failed";
        return false;
    }
    return true;
}

bool Package::open(const std::filesystem::path& path, std::string& error) {
    file_.open(path, std::ios::binary);
    if (!file_) {
        error = "cannot open the file";
        return false;
    }
    std::error_code ec;
    file_size_ = std::filesystem::file_size(path, ec);
    if (ec) {
        error = "cannot read the file's size: " + ec.message();
        return false;
    }

    std::vector<uint8_t> header;
    if (!read_at(0, kHeaderSize, header, error)) {
        error = "too small to be a package";
        return false;
    }
    if (be32(&header[0]) != kMagic) {
        error = "not a Volition package (bad magic)";
        return false;
    }
    if (be32(&header[4]) != kVersion) {
        error = "unsupported package version " + std::to_string(be32(&header[4]));
        return false;
    }
    flags_ = be32(&header[0x14C]);
    const uint32_t count = be32(&header[0x154]);
    const uint32_t package_size = be32(&header[0x158]);
    const uint32_t index_size = be32(&header[0x15C]);
    const uint32_t names_size = be32(&header[0x160]);
    data_size_ = be32(&header[0x164]);
    compressed_size_ = be32(&header[0x168]);

    if (flags_ & ~(kCompressed | kCondensed)) {
        error = "unknown package flags " + std::to_string(flags_);
        return false;
    }
    if (condensed() && !compressed()) {
        error = "condensed but not compressed";
        return false;
    }
    if (compressed() == (compressed_size_ == kNotCompressed)) {
        error = "the compression flag and compressed size disagree";
        return false;
    }
    if (package_size != file_size_) {
        error = "the header's package size does not match the file's";
        return false;
    }
    if (uint64_t{count} * kEntrySize > index_size) {
        error = "the index is smaller than its entries";
        return false;
    }

    const uint64_t names_start = align(kHeaderSize + uint64_t{index_size});
    data_start_ = align(names_start + names_size);
    const uint64_t stored_size = compressed() ? compressed_size_ : data_size_;
    if (data_start_ > file_size_ || stored_size > file_size_ - data_start_) {
        error = "the data section runs past the end of the file";
        return false;
    }

    std::vector<uint8_t> index, names;
    if (!read_at(kHeaderSize, count * size_t{kEntrySize}, index, error) ||
        !read_at(names_start, names_size, names, error))
        return false;

    entries_.resize(count);
    uint64_t stored_at = data_start_;
    for (uint32_t i = 0; i < count; ++i) {
        const uint8_t* e = &index[i * size_t{kEntrySize}];
        Entry& entry = entries_[i];
        const uint32_t name_offset = be32(e);
        entry.offset = be32(e + 8);
        entry.size = be32(e + 16);
        entry.compressed_size = be32(e + 20);

        const void* end = name_offset < names.size()
                              ? std::memchr(&names[name_offset], 0, names.size() - name_offset)
                              : nullptr;
        if (!end) {
            error = "entry " + std::to_string(i) + "'s name is outside the name table";
            return false;
        }
        entry.name.assign(reinterpret_cast<const char*>(&names[name_offset]), static_cast<const char*>(end));

        if (uint64_t{entry.offset} + entry.size > data_size_) {
            error = entry.name + " lies outside the data section";
            return false;
        }
        if (compressed() && !condensed()) {
            entry.stored_at = stored_at;
            stored_at = align(stored_at + entry.compressed_size);
            if (entry.stored_at + entry.compressed_size > data_start_ + compressed_size_) {
                error = entry.name + "'s compressed data runs past the data section";
                return false;
            }
        }
    }
    return true;
}

bool Package::read(size_t index, std::vector<uint8_t>& out, std::string& error) {
    const Entry& entry = entries_.at(index);
    if (!compressed()) return read_at(data_start_ + entry.offset, entry.size, out, error);

    if (condensed()) {
        if (condensed_data_.empty() && data_size_ != 0) {
            std::vector<uint8_t> stored;
            if (!read_at(data_start_, compressed_size_, stored, error)) return false;
            if (!inflate::zlib(stored.data(), stored.size(), data_size_, condensed_data_, error)) {
                condensed_data_.clear();
                error = "the data section: " + error;
                return false;
            }
        }
        out.assign(condensed_data_.begin() + entry.offset, condensed_data_.begin() + entry.offset + entry.size);
        return true;
    }

    std::vector<uint8_t> stored;
    if (!read_at(entry.stored_at, entry.compressed_size, stored, error)) return false;
    return inflate::zlib(stored.data(), stored.size(), entry.size, out, error);
}

}  // namespace vpp
