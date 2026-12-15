// xex.cpp - see xex.hpp.
//
// XEX2 layout (all integers big-endian):
//
//   0x00  char[4]  "XEX2"
//   0x04  u32      module flags
//   0x08  u32      offset of the PE data (end of headers)
//   0x10  u32      offset of the security info
//   0x14  u32      optional header count, followed by {u32 key, u32 value} pairs
//
//   Optional header data size is encoded in the key's low byte:
//     0x00 / 0x01  value is the data itself
//     0xFF         value is a file offset; the first u32 there is the size
//     n            value is a file offset; the data is n * 4 bytes
//
//   Security info (fields used here):
//     0x004 u32 image size        0x110 u32 load address
//     0x10C u32 image flags       0x150 u8[16] file key (AES-encrypted)
//     0x178 u32 region            0x17C u32 allowed media
//
//   The PE data is AES-128-CBC encrypted (IV 0) with the file key, which is
//   itself AES-128 encrypted with the retail key. With basic compression the
//   decrypted data is a list of {data_size, zero_size} runs: copy data_size
//   bytes, then leave zero_size bytes of zeros.
#include "xex.hpp"

#include <algorithm>
#include <cstring>
#include <fstream>
#include <iterator>

#include "aes.hpp"

namespace xex {
namespace {

// The publicly documented XEX2 retail key-encryption key (as used by Xenia
// and XenonRecomp).
constexpr uint8_t kRetailKey[16] = {0x20, 0xB1, 0x85, 0xA5, 0x9D, 0x28, 0xFD, 0xC3,
                                    0x40, 0x58, 0x3F, 0xBB, 0x08, 0x96, 0xBF, 0x91};

enum OptionalHeaderKey : uint32_t {
    kResourceInfo = 0x000002FF,
    kFileFormatInfo = 0x000003FF,
    kEntryPoint = 0x00010100,
    kImageBaseAddress = 0x00010201,
    kImportLibraries = 0x000103FF,
    kChecksumTimestamp = 0x00018002,
    kOriginalPeName = 0x000183FF,
    kStaticLibraries = 0x000200FF,
    kTlsInfo = 0x00020104,
    kDefaultStackSize = 0x00020200,
    kSystemFlags = 0x00030000,
    kExecutionInfo = 0x00040006,
};

constexpr size_t kProgressChunk = 1u << 20;

struct ParseError {
    std::string message;
};

// Bounds-checked big-endian reads; a failed check throws ParseError.
class Reader {
public:
    explicit Reader(const std::vector<uint8_t>& d) : d_(d) {}

    void need(size_t off, size_t n, const char* what) const {
        if (off > d_.size() || n > d_.size() - off)
            throw ParseError{std::string("truncated or corrupt header (") + what + ")"};
    }
    uint8_t u8(size_t off, const char* what) const {
        need(off, 1, what);
        return d_[off];
    }
    uint16_t be16(size_t off, const char* what) const {
        need(off, 2, what);
        return static_cast<uint16_t>((d_[off] << 8) | d_[off + 1]);
    }
    uint32_t be32(size_t off, const char* what) const {
        need(off, 4, what);
        return (uint32_t{d_[off]} << 24) | (uint32_t{d_[off + 1]} << 16) | (uint32_t{d_[off + 2]} << 8) |
               uint32_t{d_[off + 3]};
    }
    std::string str(size_t off, size_t max_len, const char* what) const {
        need(off, max_len, what);
        size_t n = 0;
        while (n < max_len && d_[off + n] != 0) ++n;
        return std::string(reinterpret_cast<const char*>(d_.data() + off), n);
    }

private:
    const std::vector<uint8_t>& d_;
};

uint32_t load_be32(const uint8_t* p) {
    return (uint32_t{p[0]} << 24) | (uint32_t{p[1]} << 16) | (uint32_t{p[2]} << 8) | uint32_t{p[3]};
}

uint16_t load_le16(const std::vector<uint8_t>& d, size_t off) {
    return static_cast<uint16_t>(d[off] | (d[off + 1] << 8));
}

uint32_t load_le32(const std::vector<uint8_t>& d, size_t off) {
    return uint32_t{d[off]} | (uint32_t{d[off + 1]} << 8) | (uint32_t{d[off + 2]} << 16) |
           (uint32_t{d[off + 3]} << 24);
}

}  // namespace

std::string Version::str() const {
    return std::to_string(raw >> 28) + "." + std::to_string((raw >> 24) & 0xF) + "." +
           std::to_string((raw >> 8) & 0xFFFF) + "." + std::to_string(raw & 0xFF);
}

bool File::load(const std::filesystem::path& path, std::string& error) {
    std::ifstream f(path, std::ios::binary);
    if (!f) {
        error = "cannot open file";
        return false;
    }
    data_.assign(std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>());
    if (f.bad()) {
        error = "read error";
        return false;
    }
    return parse(error);
}

bool File::parse(std::string& error) {
    h_ = Header{};
    const Reader r(data_);
    try {
        r.need(0, 0x18, "main header");
        if (std::memcmp(data_.data(), "XEX2", 4) != 0) {
            error = std::memcmp(data_.data(), "XEX", 3) == 0 ? "pre-release XEX format (not XEX2) is not supported"
                                                             : "not a XEX file (missing XEX2 magic)";
            return false;
        }
        h_.module_flags = r.be32(0x04, "module flags");
        h_.pe_offset = r.be32(0x08, "PE offset");
        h_.security_offset = r.be32(0x10, "security offset");
        const uint32_t count = r.be32(0x14, "optional header count");
        if (count > 0x400) throw ParseError{"implausible optional header count"};
        if (h_.pe_offset > data_.size()) throw ParseError{"PE data offset beyond end of file"};

        for (uint32_t i = 0; i < count; ++i)
            h_.optional_headers.push_back({r.be32(0x18 + i * 8, "optional header"),
                                           r.be32(0x18 + i * 8 + 4, "optional header")});

        const size_t s = h_.security_offset;
        h_.image_size = r.be32(s + 0x004, "security info");
        h_.image_flags = r.be32(s + 0x10C, "security info");
        h_.load_address = r.be32(s + 0x110, "security info");
        r.need(s + 0x150, 16, "security info");
        std::memcpy(h_.encrypted_file_key.data(), data_.data() + s + 0x150, 16);
        h_.region = r.be32(s + 0x178, "security info");
        h_.allowed_media = r.be32(s + 0x17C, "security info");

        bool have_format = false;
        for (const OptionalHeader& oh : h_.optional_headers) {
            const uint32_t size_class = oh.key & 0xFF;
            const uint32_t v = oh.value;
            if (size_class > 1) {
                const size_t size = size_class == 0xFF ? r.be32(v, "optional header size") : size_class * 4;
                r.need(v, size, "optional header data");
            }

            switch (oh.key) {
                case kEntryPoint: h_.entry_point = v; break;
                case kImageBaseAddress: h_.image_base = v; break;
                case kDefaultStackSize: h_.stack_size = v; break;
                case kSystemFlags: h_.system_flags = v; break;
                case kChecksumTimestamp: h_.timestamp = r.be32(v + 4, "timestamp"); break;

                case kFileFormatInfo: {
                    have_format = true;
                    const uint32_t info_size = r.be32(v, "file format info");
                    h_.encryption = r.be16(v + 4, "file format info");
                    h_.compression = r.be16(v + 6, "file format info");
                    if (h_.compression == kCompressionBasic) {
                        for (uint32_t off = 8; off + 8 <= info_size; off += 8)
                            h_.basic_blocks.push_back({r.be32(v + off, "basic compression blocks"),
                                                       r.be32(v + off + 4, "basic compression blocks")});
                    }
                    break;
                }

                case kExecutionInfo: {
                    ExecutionInfo e;
                    e.media_id = r.be32(v, "execution info");
                    e.version.raw = r.be32(v + 0x04, "execution info");
                    e.base_version.raw = r.be32(v + 0x08, "execution info");
                    e.title_id = r.be32(v + 0x0C, "execution info");
                    e.disc_number = r.u8(v + 0x12, "execution info");
                    e.disc_count = r.u8(v + 0x13, "execution info");
                    h_.execution = e;
                    break;
                }

                case kTlsInfo:
                    h_.tls = TlsInfo{r.be32(v, "TLS info"), r.be32(v + 4, "TLS info"), r.be32(v + 8, "TLS info"),
                                     r.be32(v + 12, "TLS info")};
                    break;

                case kOriginalPeName: {
                    const uint32_t size = r.be32(v, "PE name");
                    if (size >= 4) h_.original_pe_name = r.str(v + 4, size - 4, "PE name");
                    break;
                }

                case kStaticLibraries: {
                    const uint32_t size = r.be32(v, "static libraries");
                    for (uint32_t off = 4; off + 16 <= size; off += 16) {
                        StaticLibrary lib;
                        lib.name = r.str(v + off, 8, "static libraries");
                        lib.major = r.be16(v + off + 8, "static libraries");
                        lib.minor = r.be16(v + off + 10, "static libraries");
                        lib.build = r.be16(v + off + 12, "static libraries");
                        lib.qfe = r.be16(v + off + 14, "static libraries") & 0xFF;
                        h_.static_libraries.push_back(lib);
                    }
                    break;
                }

                case kResourceInfo: {
                    const uint32_t size = r.be32(v, "resource info");
                    for (uint32_t off = 4; off + 16 <= size; off += 16)
                        h_.resources.push_back({r.str(v + off, 8, "resource info"), r.be32(v + off + 8, "resource info"),
                                                r.be32(v + off + 12, "resource info")});
                    break;
                }

                case kImportLibraries: {
                    // {u32 size, u32 names size, u32 name count, names..., libraries...}
                    const uint32_t size = r.be32(v, "import libraries");
                    const uint32_t names_size = r.be32(v + 4, "import libraries");
                    const uint32_t name_count = r.be32(v + 8, "import libraries");
                    const size_t names_start = size_t{v} + 12;
                    r.need(names_start, names_size, "import library names");

                    // Names are NUL-terminated and padded to 4-byte boundaries.
                    std::vector<std::string> names;
                    for (size_t off = 0; off < names_size && names.size() < name_count;) {
                        std::string name = r.str(names_start + off, names_size - off, "import library names");
                        off = (off + name.size() + 1 + 3) & ~size_t{3};
                        names.push_back(std::move(name));
                    }

                    // Library: {u32 size, u8 digest[20], u32 id, u32 version, u32 min version,
                    //           u16 name index, u16 record count, u32 records[count]}
                    size_t p = names_start + names_size;
                    const size_t end = size_t{v} + size;
                    while (p + 0x28 <= end) {
                        const uint32_t lib_size = r.be32(p, "import library");
                        const uint16_t name_index = r.be16(p + 0x24, "import library") & 0xFF;
                        const uint16_t record_count = r.be16(p + 0x26, "import library");
                        if (lib_size < 0x28 || p + lib_size > end || 0x28 + size_t{record_count} * 4 > lib_size)
                            throw ParseError{"bad import library record"};
                        ImportLibrary lib;
                        lib.name = name_index < names.size() ? names[name_index] : "<unnamed>";
                        lib.version.raw = r.be32(p + 0x1C, "import library");
                        lib.min_version.raw = r.be32(p + 0x20, "import library");
                        for (uint32_t i = 0; i < record_count; ++i)
                            lib.records.push_back(r.be32(p + 0x28 + i * 4, "import records"));
                        h_.imports.push_back(std::move(lib));
                        p += lib_size;
                    }
                    break;
                }

                default:
                    break;
            }
        }
        if (!have_format) throw ParseError{"missing file format info header"};
    } catch (const ParseError& e) {
        error = e.message;
        return false;
    }
    return true;
}

uint64_t File::unpack_work() const { return (data_.size() - h_.pe_offset) + h_.image_size; }

bool File::unpack(std::vector<uint8_t>& image, std::string& error,
                  const std::function<void(uint64_t)>& progress) const {
    auto report = [&](uint64_t n) {
        if (progress) progress(n);
    };

    if (h_.encryption != kEncryptionNormal) {
        error = std::string("unsupported encryption: ") + encryption_name(h_.encryption) +
                " (only retail-encrypted XEXs are supported)";
        return false;
    }
    if (h_.compression != kCompressionBasic) {
        error = std::string("unsupported compression: ") + compression_name(h_.compression) +
                " (only basic compression is supported)";
        return false;
    }
    if (h_.image_size == 0 || h_.image_size > 0x20000000) {
        error = "implausible image size";
        return false;
    }

    // Recover the file key, then check it decrypts the image's "MZ" header
    // before spending time on the whole file.
    uint8_t session_key[16];
    aes::Aes128(kRetailKey).decrypt_block(h_.encrypted_file_key.data(), session_key);
    const aes::Aes128 aes(session_key);

    std::vector<uint8_t> buf(data_.begin() + h_.pe_offset, data_.end());
    if (buf.size() < 16) {
        error = "no PE data";
        return false;
    }
    uint8_t probe[16], probe_iv[16] = {};
    std::memcpy(probe, buf.data(), 16);
    aes::cbc_decrypt(aes, probe_iv, probe, 16);
    if (probe[0] != 'M' || probe[1] != 'Z') {
        error = "the retail key does not decrypt this XEX (devkit-signed or corrupt?)";
        return false;
    }

    uint8_t iv[16] = {};
    const size_t len = buf.size() & ~size_t{15};
    for (size_t off = 0; off < len; off += kProgressChunk) {
        const size_t n = std::min(kProgressChunk, len - off);
        aes::cbc_decrypt(aes, iv, buf.data() + off, n);
        report(n);
    }
    report(buf.size() - len);

    image.assign(h_.image_size, 0);
    size_t in = 0, out = 0;
    for (size_t i = 0; i < h_.basic_blocks.size(); ++i) {
        const BasicBlock& b = h_.basic_blocks[i];
        if (b.data_size > buf.size() - in) {
            error = "block " + std::to_string(i) + " runs past the end of the file";
            return false;
        }
        if (uint64_t{b.data_size} + b.zero_size > image.size() - out) {
            error = "block " + std::to_string(i) + " runs past the end of the image";
            return false;
        }
        std::memcpy(image.data() + out, buf.data() + in, b.data_size);
        in += b.data_size;
        out += b.data_size + b.zero_size;  // the zero run is already zero
        report(uint64_t{b.data_size} + b.zero_size);
    }
    report(image.size() - out);
    return true;
}

std::vector<ImportRecord> read_import_records(const Header& header, const std::vector<uint8_t>& image) {
    // Each record is a big-endian u32 in the image: type << 24 | library << 16 | ordinal.
    std::vector<ImportRecord> out;
    const uint32_t base = header.base_address();
    for (size_t lib = 0; lib < header.imports.size(); ++lib) {
        for (uint32_t addr : header.imports[lib].records) {
            ImportRecord rec;
            rec.address = addr;
            rec.library = static_cast<uint8_t>(lib);
            if (addr >= base && size_t{addr - base} + 4 <= image.size()) {
                const uint32_t v = load_be32(image.data() + (addr - base));
                rec.type = static_cast<uint8_t>(v >> 24);
                rec.ordinal = static_cast<uint16_t>(v & 0xFFFF);
            } else {
                rec.type = 0xFF;  // outside the image
            }
            out.push_back(rec);
        }
    }
    return out;
}

bool parse_pe(const std::vector<uint8_t>& image, PeInfo& pe, std::string& error) {
    // PE headers are little-endian even on the Xbox 360.
    if (image.size() < 0x40 || image[0] != 'M' || image[1] != 'Z') {
        error = "no MZ header";
        return false;
    }
    const size_t nt = load_le32(image, 0x3C);
    if (nt > image.size() || image.size() - nt < 24 + 96 || std::memcmp(image.data() + nt, "PE\0\0", 4) != 0) {
        error = "no PE header";
        return false;
    }
    pe.machine = load_le16(image, nt + 4);
    const uint16_t section_count = load_le16(image, nt + 6);
    const uint16_t optional_size = load_le16(image, nt + 20);
    const size_t opt = nt + 24;
    pe.entry_rva = load_le32(image, opt + 16);
    pe.image_base = load_le32(image, opt + 28);

    const size_t table = opt + optional_size;
    if (table > image.size() || (image.size() - table) / 40 < section_count) {
        error = "section table out of range";
        return false;
    }
    for (uint16_t i = 0; i < section_count; ++i) {
        const size_t s = table + size_t{i} * 40;
        PeSection sec;
        size_t len = 0;
        while (len < 8 && image[s + len] != 0) ++len;
        sec.name.assign(reinterpret_cast<const char*>(image.data() + s), len);
        sec.virtual_size = load_le32(image, s + 8);
        sec.virtual_address = load_le32(image, s + 12);
        sec.characteristics = load_le32(image, s + 36);
        pe.sections.push_back(sec);
    }
    return true;
}

const char* compression_name(uint16_t compression) {
    switch (compression) {
        case kCompressionNone: return "none";
        case kCompressionBasic: return "basic";
        case kCompressionNormal: return "LZX";
        case kCompressionDelta: return "delta patch";
        default: return "unknown";
    }
}

const char* encryption_name(uint16_t encryption) {
    switch (encryption) {
        case kEncryptionNone: return "none";
        case kEncryptionNormal: return "AES-128";
        default: return "unknown";
    }
}

std::string module_flags_string(uint32_t flags) {
    static const struct {
        uint32_t bit;
        const char* name;
    } kFlags[] = {{0x01, "title"},       {0x02, "exports-to-title"}, {0x04, "system-debugger"},
                  {0x08, "dll"},         {0x10, "module-patch"},     {0x20, "full-patch"},
                  {0x40, "delta-patch"}, {0x80, "user-mode"}};
    std::string out;
    for (const auto& f : kFlags) {
        if (flags & f.bit) {
            if (!out.empty()) out += ", ";
            out += f.name;
        }
    }
    return out.empty() ? "none" : out;
}

}  // namespace xex
