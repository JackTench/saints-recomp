// xdvdfs.cpp - see xdvdfs.hpp.
//
// On-disc format (all integers little-endian, sector size 2048):
//
//   Volume descriptor, at partition + 32 sectors (0x10000):
//     0x000  char[20]  "MICROSOFT*XBOX*MEDIA"
//     0x014  u32       root directory sector
//     0x018  u32       root directory size in bytes
//     0x01C  u64       creation time (FILETIME)
//     0x7EC  char[20]  "MICROSOFT*XBOX*MEDIA"
//
//   A directory is a table of entries forming a binary search tree, rooted at
//   offset 0 of the table. Each entry is 4-byte aligned and never crosses a
//   sector boundary; unused space is padded with 0xFF.
//     0x00  u16  left child offset, in 4-byte units (0 = none)
//     0x02  u16  right child offset, in 4-byte units (0 = none)
//     0x04  u32  start sector (relative to the partition)
//     0x08  u32  size in bytes
//     0x0C  u8   attributes (0x10 = directory)
//     0x0D  u8   name length
//     0x0E  char name[name length]
#include "xdvdfs.hpp"

#include <algorithm>
#include <cstring>

namespace xdvdfs {
namespace {

constexpr char kMagic[] = "MICROSOFT*XBOX*MEDIA";
constexpr size_t kMagicLen = sizeof(kMagic) - 1;
constexpr uint64_t kVolumeDescriptorOffset = 32 * kSectorSize;
constexpr size_t kEntryHeaderSize = 14;
constexpr uint32_t kMaxDirectorySize = 64u * 1024 * 1024;  // sanity cap
constexpr int kMaxDepth = 128;
constexpr size_t kReadChunk = 4u * 1024 * 1024;

struct Layout {
    const char* name;
    uint64_t offset;
};

// Where the game partition starts for each disc format.
constexpr Layout kLayouts[] = {
    {"XGD2 (Xbox 360)", 0x0FD90000},
    {"XGD3 (Xbox 360)", 0x02080000},
    {"XGD1 (original Xbox)", 0x18300000},
    {"XISO (game partition only)", 0x00000000},
};

uint16_t rd16(const uint8_t* p) { return static_cast<uint16_t>(p[0] | (p[1] << 8)); }

uint32_t rd32(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

uint64_t rd64(const uint8_t* p) {
    return static_cast<uint64_t>(rd32(p)) | (static_cast<uint64_t>(rd32(p + 4)) << 32);
}

char ascii_lower(char c) { return (c >= 'A' && c <= 'Z') ? static_cast<char>(c - 'A' + 'a') : c; }

bool less_ci(const std::string& a, const std::string& b) {
    return std::lexicographical_compare(a.begin(), a.end(), b.begin(), b.end(), [](char x, char y) {
        return static_cast<unsigned char>(ascii_lower(x)) < static_cast<unsigned char>(ascii_lower(y));
    });
}

}  // namespace

bool Image::read_at(uint64_t partition_relative_offset, void* dst, size_t len) {
    const uint64_t abs = partition_offset_ + partition_relative_offset;
    if (abs > image_size_ || len > image_size_ - abs) return false;
    file_.clear();
    file_.seekg(static_cast<std::streamoff>(abs), std::ios::beg);
    if (!file_) return false;
    file_.read(static_cast<char*>(dst), static_cast<std::streamsize>(len));
    return file_.gcount() == static_cast<std::streamsize>(len);
}

bool Image::in_bounds(uint32_t sector, uint64_t size) const {
    const uint64_t start = partition_offset_ + static_cast<uint64_t>(sector) * kSectorSize;
    return start <= image_size_ && size <= image_size_ - start;
}

bool Image::open(const std::filesystem::path& path, std::string& error) {
    std::error_code ec;
    image_size_ = std::filesystem::file_size(path, ec);
    if (ec) {
        error = "cannot stat image: " + ec.message();
        return false;
    }
    file_.open(path, std::ios::binary);
    if (!file_) {
        error = "cannot open image for reading";
        return false;
    }

    uint8_t vd[kSectorSize];
    for (const Layout& layout : kLayouts) {
        partition_offset_ = layout.offset;
        if (!read_at(kVolumeDescriptorOffset, vd, sizeof(vd))) continue;
        if (std::memcmp(vd, kMagic, kMagicLen) != 0) continue;
        if (std::memcmp(vd + 0x7EC, kMagic, kMagicLen) != 0) continue;

        layout_name_ = layout.name;
        root_sector_ = rd32(vd + 0x14);
        root_size_ = rd32(vd + 0x18);
        timestamp_ = rd64(vd + 0x1C);
        return true;
    }

    partition_offset_ = 0;
    error = "no XDVDFS volume descriptor found (not an Xbox / Xbox 360 game disc image?)";
    return false;
}

bool Image::list(std::vector<Entry>& out, std::string& error) {
    out.clear();
    std::vector<uint32_t> dir_stack;
    return walk_directory(root_sector_, root_size_, "", 0, dir_stack, out, error);
}

bool Image::walk_directory(uint32_t sector, uint32_t size, const std::string& prefix, int depth,
                           std::vector<uint32_t>& dir_stack, std::vector<Entry>& out,
                           std::string& error) {
    const std::string where = prefix.empty() ? "/" : prefix;
    if (size == 0) return true;  // empty directory
    if (depth > kMaxDepth) {
        error = "directory nesting too deep at " + where;
        return false;
    }
    if (std::find(dir_stack.begin(), dir_stack.end(), sector) != dir_stack.end()) {
        error = "directory loop detected at " + where;
        return false;
    }
    if (size > kMaxDirectorySize || !in_bounds(sector, size)) {
        error = "directory table out of range at " + where;
        return false;
    }

    std::vector<uint8_t> table(size);
    if (!read_at(static_cast<uint64_t>(sector) * kSectorSize, table.data(), table.size())) {
        error = "failed to read directory table at " + where;
        return false;
    }

    // Walk the binary tree iteratively, guarding against malformed links.
    std::vector<Entry> children;
    std::vector<uint32_t> pending{0};
    std::vector<bool> visited(table.size() / 4 + 1, false);
    while (!pending.empty()) {
        const uint32_t off = pending.back();
        pending.pop_back();
        if (visited[off / 4]) {
            error = "corrupt directory tree (cycle) at " + where;
            return false;
        }
        visited[off / 4] = true;

        if (table.size() < kEntryHeaderSize || off > table.size() - kEntryHeaderSize) {
            error = "directory entry out of range at " + where;
            return false;
        }
        const uint8_t* e = table.data() + off;
        const uint16_t left = rd16(e + 0);
        const uint16_t right = rd16(e + 2);
        if (left == 0xFFFF && right == 0xFFFF) continue;  // padding / empty-table marker

        const uint8_t name_len = e[13];
        if (name_len == 0 || off + kEntryHeaderSize + name_len > table.size()) {
            error = "bad directory entry name at " + where;
            return false;
        }

        Entry entry;
        entry.sector = rd32(e + 4);
        entry.size = rd32(e + 8);
        entry.attributes = e[12];
        entry.name.assign(reinterpret_cast<const char*>(e + kEntryHeaderSize), name_len);
        entry.path = prefix.empty() ? entry.name : prefix + "/" + entry.name;
        entry.depth = depth;
        children.push_back(std::move(entry));

        for (uint16_t child : {left, right}) {
            if (child == 0) continue;
            const uint32_t child_off = static_cast<uint32_t>(child) * 4;
            if (child_off >= table.size()) {
                error = "directory tree link out of range at " + where;
                return false;
            }
            pending.push_back(child_off);
        }
    }

    std::sort(children.begin(), children.end(),
              [](const Entry& a, const Entry& b) { return less_ci(a.name, b.name); });

    dir_stack.push_back(sector);
    for (Entry& child : children) {
        out.push_back(child);
        if (child.is_directory()) {
            if (!walk_directory(child.sector, child.size, child.path, depth + 1, dir_stack, out, error))
                return false;
        } else if (!in_bounds(child.sector, child.size)) {
            error = "file data out of range: " + child.path;
            return false;
        }
    }
    dir_stack.pop_back();
    return true;
}

bool Image::read_file(const Entry& entry, const Sink& sink, std::string& error) {
    if (entry.is_directory()) {
        error = "not a file: " + entry.path;
        return false;
    }
    if (!in_bounds(entry.sector, entry.size)) {
        error = "file data out of range: " + entry.path;
        return false;
    }

    std::vector<char> buf(std::min<size_t>(kReadChunk, entry.size));
    uint64_t offset = static_cast<uint64_t>(entry.sector) * kSectorSize;
    uint64_t remaining = entry.size;
    while (remaining > 0) {
        const size_t n = static_cast<size_t>(std::min<uint64_t>(remaining, buf.size()));
        if (!read_at(offset, buf.data(), n)) {
            error = "read error in " + entry.path;
            return false;
        }
        if (!sink(buf.data(), n)) {
            error = "write error for " + entry.path;
            return false;
        }
        offset += n;
        remaining -= n;
    }
    return true;
}

}  // namespace xdvdfs
