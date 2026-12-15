// xex-unpacker - inspect and unpack Xbox 360 executables (XEX2).
//
// Builds on Linux and Windows with only the C++17 standard library.
#include "console.hpp"
#include "xex.hpp"

#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

namespace fs = std::filesystem;
using console::format;
using console::format_bytes;

namespace {

constexpr const char* kVersion = "1.0.0";

struct Options {
    fs::path input;
    fs::path output;
    bool info = false;
    bool imports = false;
    bool force = false;
    console::Config console;
};

void print_usage(FILE* f) {
    std::fputs(
        "Usage: xex-unpacker [options] <file.xex> [output]\n"
        "\n"
        "Decrypts and decompresses an Xbox 360 executable (XEX2) into its in-memory\n"
        "PE image (the \"basefile\"), laid out as it is loaded at the image base\n"
        "address. The output defaults to the input path with a .pe extension.\n"
        "\n"
        "Supports retail-encrypted XEXs with basic compression (what this\n"
        "project's disc uses).\n"
        "\n"
        "Options:\n"
        "  -i, --info         print header information only, write nothing\n"
        "      --imports      also list every import record (library, ordinal, address, type)\n"
        "  -f, --force        overwrite the output file if it exists\n"
        "  -v, --verbose      log debug detail (optional headers, compression blocks)\n"
        "  -q, --quiet        only log warnings, errors and the final summary\n"
        "      --no-progress  do not show progress\n"
        "      --no-color     do not use colours (also honours NO_COLOR)\n"
        "  -h, --help         show this help\n"
        "      --version      show the version\n"
        "\n"
        "Logs go to stdout, warnings and errors to stderr. The progress bar is drawn\n"
        "on stderr when it is a terminal; otherwise progress is logged every 10%.\n"
        "Exit status: 0 success, 1 errors, 2 bad usage.\n",
        f);
}

// Converts a path to UTF-8 for printing, independent of C++17/C++20 u8string type.
std::string to_utf8(const fs::path& p) {
    const auto s = p.u8string();
    return std::string(s.begin(), s.end());
}

std::string hex32(uint32_t v) { return format("0x%08X", v); }

// Formats a Unix timestamp as a UTC date without relying on gmtime variants.
std::string format_unix_time(uint32_t t) {
    const int64_t days = t / 86400;
    const int64_t rem = t % 86400;
    // Howard Hinnant's civil_from_days (days >= 0 here).
    const int64_t z = days + 719468;
    const int64_t era = z / 146097;
    const int64_t doe = z - era * 146097;
    const int64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    const int64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    const int64_t mp = (5 * doy + 2) / 153;
    const int64_t d = doy - (153 * mp + 2) / 5 + 1;
    const int64_t m = mp < 10 ? mp + 3 : mp - 9;
    const int64_t y = yoe + era * 400 + (m <= 2 ? 1 : 0);
    return format("%04lld-%02lld-%02lld %02lld:%02lld:%02lld UTC", static_cast<long long>(y),
                  static_cast<long long>(m), static_cast<long long>(d), static_cast<long long>(rem / 3600),
                  static_cast<long long>(rem % 3600 / 60), static_cast<long long>(rem % 60));
}

void field(const char* label, const std::string& value) {
    console::info(format("%-18s %s", (std::string(label) + ":").c_str(), value.c_str()));
}

void log_header(const xex::Header& h) {
    field("Module flags", hex32(h.module_flags) + " (" + xex::module_flags_string(h.module_flags) + ")");
    if (h.execution) {
        field("Title ID", hex32(h.execution->title_id));
        field("Media ID", hex32(h.execution->media_id));
        field("Version", h.execution->version.str() + " (base " + h.execution->base_version.str() + ")");
        field("Disc", format("%u of %u", h.execution->disc_number, h.execution->disc_count));
    }
    if (!h.original_pe_name.empty()) field("Original PE name", h.original_pe_name);
    if (h.timestamp && *h.timestamp) field("Build timestamp", format_unix_time(*h.timestamp));
    if (h.entry_point) field("Entry point", hex32(*h.entry_point));
    field("Image base", hex32(h.base_address()));
    field("Image size", format("%s (0x%X)", format_bytes(h.image_size).c_str(), h.image_size));
    if (h.stack_size) field("Default stack", format_bytes(*h.stack_size));
    if (h.tls)
        field("TLS", format("%u slots, data at 0x%08X, %u bytes", h.tls->slot_count, h.tls->raw_data_address,
                            h.tls->data_size));
    field("Encryption", xex::encryption_name(h.encryption));
    field("Compression", h.compression == xex::kCompressionBasic
                             ? format("basic, %zu blocks", h.basic_blocks.size())
                             : std::string(xex::compression_name(h.compression)));
    field("Region", h.region == 0xFFFFFFFF ? "0xFFFFFFFF (region free)" : hex32(h.region));
    field("Allowed media", hex32(h.allowed_media));
    field("Image flags", hex32(h.image_flags));
    if (h.system_flags) field("System flags", hex32(*h.system_flags));
    for (const auto& lib : h.imports)
        field("Imports", format("%-13s v%s (min v%s), %zu records", lib.name.c_str(), lib.version.str().c_str(),
                                lib.min_version.str().c_str(), lib.records.size()));
    for (const auto& lib : h.static_libraries)
        field("Static library", format("%-8s %u.%u.%u.%u", lib.name.c_str(), lib.major, lib.minor, lib.build, lib.qfe));
    for (const auto& res : h.resources)
        field("Resource", format("%-8s at 0x%08X, %s", res.name.c_str(), res.address, format_bytes(res.size).c_str()));

    if (console::verbose()) {
        console::debug(format("Headers end at 0x%X, security info at 0x%X", h.pe_offset, h.security_offset));
        for (const auto& oh : h.optional_headers)
            console::debug(format("Optional header %08X = %08X", oh.key, oh.value));
        for (size_t i = 0; i < h.basic_blocks.size(); ++i)
            console::debug(format("Block %zu: %s data, then %s zeros", i,
                                  format_bytes(h.basic_blocks[i].data_size).c_str(),
                                  format_bytes(h.basic_blocks[i].zero_size).c_str()));
    }
}

std::string section_flags(uint32_t c) {
    std::string s;
    s += (c & 0x40000000) ? 'r' : '-';
    s += (c & 0x80000000) ? 'w' : '-';
    s += (c & 0x20000000) ? 'x' : '-';
    if (c & 0x00000020) s += " code";
    if (c & 0x00000040) s += " data";
    if (c & 0x00000080) s += " bss";
    return s;
}

// Logs the PE header of the unpacked image; returns false if it looks wrong.
bool log_pe(const xex::Header& h, const std::vector<uint8_t>& image) {
    xex::PeInfo pe;
    std::string error;
    if (!xex::parse_pe(image, pe, error)) {
        console::error("The unpacked image has no valid PE header: " + error);
        return false;
    }
    field("PE machine", format("0x%04X%s", pe.machine, pe.machine == 0x01F2 ? " (PowerPC big-endian)" : ""));
    field("PE entry point", hex32(pe.image_base + pe.entry_rva));
    for (const auto& s : pe.sections)
        field("Section", format("%-8s 0x%08X-0x%08X %10s  %s", s.name.c_str(), pe.image_base + s.virtual_address,
                                pe.image_base + s.virtual_address + s.virtual_size,
                                format_bytes(s.virtual_size).c_str(), section_flags(s.characteristics).c_str()));

    if (pe.machine != 0x01F2) console::warn("PE machine is not PowerPC big-endian (0x01F2)");
    if (pe.image_base != h.base_address())
        console::warn(format("PE image base 0x%08X differs from the XEX image base 0x%08X", pe.image_base,
                             h.base_address()));
    if (h.entry_point && pe.image_base + pe.entry_rva != *h.entry_point)
        console::warn("PE entry point differs from the XEX entry point");
    return true;
}

void print_imports(const xex::Header& h, const std::vector<uint8_t>& image) {
    std::printf("\n%-13s %-8s %-10s %s\n", "library", "ordinal", "address", "type");
    for (const auto& r : xex::read_import_records(h, image)) {
        const char* type = r.type == 0 ? "variable" : r.type == 1 ? "function thunk" : "unknown";
        std::printf("%-13s 0x%04X   0x%08X %s\n", h.imports[r.library].name.c_str(), r.ordinal, r.address, type);
    }
    std::fflush(stdout);
}

int run(const Options& opt) {
    console::info(format("xex-unpacker %s", kVersion));
    console::info("Opening " + to_utf8(opt.input));

    xex::File file;
    std::string error;
    if (!file.load(opt.input, error)) {
        console::error(to_utf8(opt.input) + ": " + error);
        return 1;
    }
    const xex::Header& h = file.header();
    log_header(h);
    if (opt.info && !opt.imports) return 0;

    fs::path out_path = opt.output;
    if (out_path.empty()) out_path = fs::path(opt.input).replace_extension(".pe");
    std::error_code ec;
    if (!opt.info && !opt.force && fs::exists(out_path, ec)) {
        console::error("Output " + to_utf8(out_path) + " already exists (use --force to overwrite)");
        return 1;
    }

    console::info("Decrypting and decompressing...");
    std::vector<uint8_t> image;
    console::progress::begin(file.unpack_work(), 1);
    console::progress::set_file(1, to_utf8(opt.input.filename()));
    const bool ok = file.unpack(image, error, [](uint64_t n) { console::progress::advance(n); });
    console::progress::end();
    if (!ok) {
        console::error("Unpack failed: " + error);
        return 1;
    }
    if (!log_pe(h, image)) return 1;

    if (opt.imports) print_imports(h, image);
    if (opt.info) return 0;

    if (out_path.has_parent_path()) fs::create_directories(out_path.parent_path(), ec);
    std::ofstream out(out_path, std::ios::binary | std::ios::trunc);
    out.write(reinterpret_cast<const char*>(image.data()), static_cast<std::streamsize>(image.size()));
    out.close();
    if (!out) {
        console::error("Failed to write " + to_utf8(out_path));
        fs::remove(out_path, ec);
        return 1;
    }
    console::success(format("Wrote %s (%s) in %s, load it at 0x%08X", to_utf8(out_path).c_str(),
                            format_bytes(image.size()).c_str(),
                            console::format_duration(console::elapsed_seconds()).c_str(), h.base_address()));
    return 0;
}

// Compares a native argument string against an ASCII literal.
template <typename CharT>
bool arg_is(const std::basic_string<CharT>& arg, const char* lit) {
    size_t i = 0;
    for (; lit[i]; ++i)
        if (i >= arg.size() || arg[i] != static_cast<CharT>(lit[i])) return false;
    return i == arg.size();
}

template <typename CharT>
int main_impl(int argc, CharT** argv) {
    Options opt;
    std::vector<fs::path> positional;
    bool options_done = false;
    for (int i = 1; i < argc; ++i) {
        const std::basic_string<CharT> a = argv[i];
        if (!options_done && a.size() > 1 && a[0] == '-') {
            if (arg_is(a, "--")) options_done = true;
            else if (arg_is(a, "-i") || arg_is(a, "--info")) opt.info = true;
            else if (arg_is(a, "--imports")) opt.imports = true;
            else if (arg_is(a, "-f") || arg_is(a, "--force")) opt.force = true;
            else if (arg_is(a, "-v") || arg_is(a, "--verbose")) opt.console.verbose = true;
            else if (arg_is(a, "-q") || arg_is(a, "--quiet")) opt.console.quiet = true;
            else if (arg_is(a, "--no-progress")) opt.console.progress = false;
            else if (arg_is(a, "--no-color")) opt.console.color = false;
            else if (arg_is(a, "--version")) {
                std::printf("xex-unpacker %s\n", kVersion);
                return 0;
            } else if (arg_is(a, "-h") || arg_is(a, "--help")) {
                print_usage(stdout);
                return 0;
            } else {
                std::fprintf(stderr, "error: unknown option %s\n\n", to_utf8(fs::path(a)).c_str());
                print_usage(stderr);
                return 2;
            }
        } else {
            positional.emplace_back(a);
        }
    }
    if (positional.empty() || positional.size() > 2) {
        print_usage(stderr);
        return 2;
    }
    opt.input = positional[0];
    if (positional.size() == 2) opt.output = positional[1];

    console::init(opt.console);
    try {
        return run(opt);
    } catch (const std::exception& ex) {
        console::progress::end();
        console::error(std::string("Unexpected failure: ") + ex.what());
        return 1;
    }
}

}  // namespace

#ifdef _WIN32
// wmain receives arguments as UTF-16, so non-ASCII paths work on Windows.
// (MinGW needs -municode; the CMake build adds it.)
int wmain(int argc, wchar_t** argv) { return main_impl(argc, argv); }
#else
int main(int argc, char** argv) { return main_impl(argc, argv); }
#endif
