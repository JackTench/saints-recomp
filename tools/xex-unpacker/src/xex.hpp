// xex.hpp - XEX2 (Xbox 360 executable) parser and unpacker.
//
// Parses the XEX2 headers and turns the embedded PE into its in-memory layout
// (the "basefile" that recompilers and disassemblers load at the image base).
//
// Scope: exactly what this project's disc needs - AES-128 encryption with the
// retail key and "basic" compression (stored data followed by runs of zeros).
// Other variants (unencrypted, devkit-signed, LZX-compressed, delta patches)
// are recognised and reported as unsupported.
#pragma once

#include <array>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <string>
#include <vector>

namespace xex {

enum Encryption : uint16_t { kEncryptionNone = 0, kEncryptionNormal = 1 };
enum Compression : uint16_t { kCompressionNone = 0, kCompressionBasic = 1, kCompressionNormal = 2, kCompressionDelta = 3 };

struct Version {
    uint32_t raw = 0;
    std::string str() const;  // major.minor.build.qfe
};

struct OptionalHeader {
    uint32_t key = 0;
    uint32_t value = 0;  // inline value, or file offset of the data
};

struct ImportLibrary {
    std::string name;
    Version version, min_version;
    std::vector<uint32_t> records;  // virtual addresses of import records in the image
};

struct StaticLibrary {
    std::string name;
    uint16_t major = 0, minor = 0, build = 0, qfe = 0;
};

struct Resource {
    std::string name;
    uint32_t address = 0, size = 0;
};

struct BasicBlock {
    uint32_t data_size = 0, zero_size = 0;
};

struct ExecutionInfo {
    uint32_t media_id = 0;
    Version version, base_version;
    uint32_t title_id = 0;
    uint8_t disc_number = 0, disc_count = 0;
};

struct TlsInfo {
    uint32_t slot_count = 0, raw_data_address = 0, data_size = 0, raw_data_size = 0;
};

struct Header {
    uint32_t module_flags = 0;
    uint32_t pe_offset = 0;  // file offset of the encrypted PE data
    uint32_t security_offset = 0;
    std::vector<OptionalHeader> optional_headers;

    // Security info.
    uint32_t image_size = 0;
    uint32_t image_flags = 0;
    uint32_t load_address = 0;
    uint32_t region = 0;
    uint32_t allowed_media = 0;
    std::array<uint8_t, 16> encrypted_file_key{};

    // File format.
    uint16_t encryption = kEncryptionNone;
    uint16_t compression = kCompressionNone;
    std::vector<BasicBlock> basic_blocks;

    // Optional headers.
    std::optional<uint32_t> entry_point, image_base, stack_size, system_flags, timestamp;
    std::optional<ExecutionInfo> execution;
    std::optional<TlsInfo> tls;
    std::string original_pe_name;
    std::vector<ImportLibrary> imports;
    std::vector<StaticLibrary> static_libraries;
    std::vector<Resource> resources;

    uint32_t base_address() const { return image_base.value_or(load_address); }
};

struct ImportRecord {
    uint32_t address = 0;  // where the record lives in the image
    uint8_t type = 0;      // 0 = variable / import address slot, 1 = function thunk
    uint8_t library = 0;   // index into Header::imports
    uint16_t ordinal = 0;
};

struct PeSection {
    std::string name;
    uint32_t virtual_address = 0, virtual_size = 0, characteristics = 0;
};

struct PeInfo {
    uint16_t machine = 0;
    uint32_t entry_rva = 0;
    uint32_t image_base = 0;
    std::vector<PeSection> sections;
};

class File {
public:
    bool load(const std::filesystem::path& path, std::string& error);
    const Header& header() const { return h_; }

    // Total bytes of work unpack() reports through `progress`.
    uint64_t unpack_work() const;

    // Decrypts and decompresses the PE image (header().image_size bytes).
    bool unpack(std::vector<uint8_t>& image, std::string& error,
                const std::function<void(uint64_t)>& progress = {}) const;

private:
    bool parse(std::string& error);

    std::vector<uint8_t> data_;
    Header h_;
};

// Reads the import records out of an unpacked image.
std::vector<ImportRecord> read_import_records(const Header& header, const std::vector<uint8_t>& image);

// Parses the PE headers at the start of an unpacked image.
bool parse_pe(const std::vector<uint8_t>& image, PeInfo& pe, std::string& error);

const char* compression_name(uint16_t compression);
const char* encryption_name(uint16_t encryption);
std::string module_flags_string(uint32_t flags);

}  // namespace xex
