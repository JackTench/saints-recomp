// xiso-extractor - list / extract Xbox and Xbox 360 disc images (XDVDFS).
//
// Builds on Linux and Windows with only the C++17 standard library.
#include "console.hpp"
#include "xdvdfs.hpp"

#include <atomic>
#include <csignal>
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

constexpr const char* kVersion = "1.1.0";

std::atomic<bool> g_interrupted{false};

void on_sigint(int) { g_interrupted = true; }

struct Options {
    fs::path image;
    fs::path output;
    bool list = false;
    bool info = false;
    bool force = false;
    console::Config console;
};

void print_usage(FILE* f) {
    std::fputs(
        "Usage: xiso-extractor [options] <image.iso> [output-dir]\n"
        "\n"
        "Extracts an Xbox / Xbox 360 disc image (XISO, XGD1, XGD2 or XGD3,\n"
        "e.g. a Redump dump). The output directory defaults to the image name\n"
        "without its extension.\n"
        "\n"
        "Options:\n"
        "  -l, --list         list the contents instead of extracting\n"
        "  -i, --info         print volume information only\n"
        "  -f, --force        extract into a non-empty output directory, overwriting files\n"
        "  -v, --verbose      log debug detail (sectors, offsets, destination paths)\n"
        "  -q, --quiet        only log warnings, errors and the final summary\n"
        "      --no-progress  do not show progress\n"
        "      --no-color     do not use colours (also honours NO_COLOR)\n"
        "  -h, --help         show this help\n"
        "      --version      show the version\n"
        "\n"
        "Logs go to stdout, warnings and errors to stderr. The progress bar is drawn\n"
        "on stderr when it is a terminal; otherwise progress is logged every 10%.\n"
        "Exit status: 0 success, 1 errors, 2 bad usage, 130 interrupted.\n",
        f);
}

// Converts a path to UTF-8 for printing, independent of C++17/C++20 u8string type.
std::string to_utf8(const fs::path& p) {
    const auto s = p.u8string();
    return std::string(s.begin(), s.end());
}

// Builds a path from UTF-8 bytes, independent of C++17/C++20.
fs::path from_utf8(const std::string& s) {
#if defined(__cpp_char8_t)
    return fs::path(std::u8string(s.begin(), s.end()));
#else
    return fs::u8path(s);
#endif
}

// XDVDFS names are single-byte; treat bytes >= 0x80 as Latin-1.
std::string latin1_to_utf8(const std::string& in) {
    std::string out;
    out.reserve(in.size());
    for (unsigned char c : in) {
        if (c < 0x80) {
            out.push_back(static_cast<char>(c));
        } else {
            out.push_back(static_cast<char>(0xC0 | (c >> 6)));
            out.push_back(static_cast<char>(0x80 | (c & 0x3F)));
        }
    }
    return out;
}

// Rejects names that would escape the output directory or that cannot be
// created on Windows, so extraction behaves the same on every platform.
bool is_safe_component(const std::string& name) {
    if (name.empty() || name == "." || name == "..") return false;
    for (unsigned char c : name) {
        if (c < 0x20 || c == 0x7F) return false;
        switch (c) {
            case '/': case '\\': case ':': case '*': case '?':
            case '"': case '<': case '>': case '|':
                return false;
            default:
                break;
        }
    }
    if (name.back() == '.' || name.back() == ' ') return false;

    // Windows reserved device names, with or without an extension.
    std::string stem = name.substr(0, name.find('.'));
    for (char& c : stem) c = static_cast<char>((c >= 'a' && c <= 'z') ? c - 'a' + 'A' : c);
    static const char* const kReserved[] = {"CON", "PRN", "AUX", "NUL"};
    for (const char* r : kReserved)
        if (stem == r) return false;
    if (stem.size() == 4 && (stem.compare(0, 3, "COM") == 0 || stem.compare(0, 3, "LPT") == 0) &&
        stem[3] >= '0' && stem[3] <= '9')
        return false;
    return true;
}

// Maps an on-disc '/'-separated path to a host path under `root`.
bool host_path(const fs::path& root, const std::string& disc_path, fs::path& out) {
    out = root;
    size_t start = 0;
    while (start <= disc_path.size()) {
        size_t end = disc_path.find('/', start);
        if (end == std::string::npos) end = disc_path.size();
        const std::string part = disc_path.substr(start, end - start);
        if (!is_safe_component(part)) return false;
        out /= from_utf8(latin1_to_utf8(part));
        start = end + 1;
    }
    return true;
}

// Formats a Windows FILETIME as a UTC date without relying on gmtime variants.
std::string format_filetime(uint64_t ft) {
    if (ft == 0) return "(none)";
    const int64_t secs = static_cast<int64_t>(ft / 10000000ULL) - 11644473600LL;
    int64_t days = secs / 86400;
    int64_t rem = secs % 86400;
    if (rem < 0) {
        rem += 86400;
        --days;
    }
    // Howard Hinnant's civil_from_days.
    const int64_t z = days + 719468;
    const int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    const int64_t doe = z - era * 146097;
    const int64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    const int64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    const int64_t mp = (5 * doy + 2) / 153;
    const int64_t d = doy - (153 * mp + 2) / 5 + 1;
    const int64_t m = mp < 10 ? mp + 3 : mp - 9;
    const int64_t y = yoe + era * 400 + (m <= 2 ? 1 : 0);
    return format("%04lld-%02lld-%02lld %02lld:%02lld:%02lld UTC", static_cast<long long>(y),
                  static_cast<long long>(m), static_cast<long long>(d),
                  static_cast<long long>(rem / 3600), static_cast<long long>(rem % 3600 / 60),
                  static_cast<long long>(rem % 60));
}

void log_image_info(const xdvdfs::Image& img) {
    console::info(format("Image size:       %s (%llu bytes)", format_bytes(img.image_size()).c_str(),
                         static_cast<unsigned long long>(img.image_size())));
    console::info(format("Layout:           %s", img.layout_name()));
    console::info(format("Partition offset: 0x%llX",
                         static_cast<unsigned long long>(img.partition_offset())));
    console::info(format("Root directory:   sector %u, %u bytes", img.root_sector(), img.root_size()));
    console::info(format("Created:          %s", format_filetime(img.timestamp()).c_str()));
}

bool dir_is_nonempty(const fs::path& p) {
    std::error_code ec;
    if (!fs::exists(p, ec)) return false;
    if (!fs::is_directory(p, ec)) return true;
    return fs::directory_iterator(p, ec) != fs::directory_iterator();
}

void remove_partial(const fs::path& p) {
    std::error_code ec;
    if (fs::remove(p, ec))
        console::debug("Removed partial file " + to_utf8(p));
    else if (ec)
        console::warn("Could not remove partial file " + to_utf8(p) + ": " + ec.message());
}

int run(const Options& opt) {
    console::info(format("xiso-extractor %s", kVersion));
    console::info("Opening " + to_utf8(opt.image));

    xdvdfs::Image img;
    std::string error;
    if (!img.open(opt.image, error)) {
        console::error(to_utf8(opt.image) + ": " + error);
        return 1;
    }
    log_image_info(img);
    if (opt.info) return 0;

    console::info("Reading directory tree...");
    std::vector<xdvdfs::Entry> entries;
    if (!img.list(entries, error)) {
        console::error("Failed to read the directory tree: " + error);
        return 1;
    }

    uint64_t file_count = 0, dir_count = 0, total_bytes = 0;
    for (const auto& e : entries) {
        if (e.is_directory()) {
            ++dir_count;
        } else {
            ++file_count;
            total_bytes += e.size;
        }
    }
    console::info(format("Found %llu files in %llu directories, %s",
                         static_cast<unsigned long long>(file_count),
                         static_cast<unsigned long long>(dir_count), format_bytes(total_bytes).c_str()));

    if (opt.list) {
        for (const auto& e : entries) {
            if (e.is_directory())
                std::printf("%14s  %s/\n", "<DIR>", latin1_to_utf8(e.path).c_str());
            else
                std::printf("%14llu  %s\n", static_cast<unsigned long long>(e.size),
                            latin1_to_utf8(e.path).c_str());
        }
        std::fflush(stdout);
        return 0;
    }

    // Prepare the output directory.
    fs::path out_root = opt.output.empty() ? opt.image.stem() : opt.output;
    std::error_code ec;
    if (!opt.force && dir_is_nonempty(out_root)) {
        console::error("Output directory " + to_utf8(out_root) +
                       " is not empty (use --force to extract into it anyway)");
        return 1;
    }
    fs::create_directories(out_root, ec);
    if (ec) {
        console::error("Cannot create " + to_utf8(out_root) + ": " + ec.message());
        return 1;
    }
    const fs::path abs_root = fs::absolute(out_root, ec);
    console::info("Extracting to " + to_utf8(ec ? out_root : abs_root));

    const fs::space_info space = fs::space(out_root, ec);
    if (!ec) {
        console::debug(format("Free space at destination: %s", format_bytes(space.available).c_str()));
        if (space.available < total_bytes) {
            const std::string msg = format("Not enough free space: need %s, have %s",
                                           format_bytes(total_bytes).c_str(),
                                           format_bytes(space.available).c_str());
            if (!opt.force) {
                console::error(msg + " (use --force to try anyway)");
                return 1;
            }
            console::warn(msg);
        }
    } else {
        console::warn("Could not check free space: " + ec.message());
    }

    std::signal(SIGINT, on_sigint);

    std::vector<std::string> failures;
    uint64_t written_files = 0, written_bytes = 0, file_index = 0;
    const int width = static_cast<int>(std::to_string(file_count).size());

    console::progress::begin(total_bytes, file_count);
    for (const auto& e : entries) {
        if (g_interrupted) break;
        const std::string shown = latin1_to_utf8(e.path);

        if (!e.is_directory()) {
            ++file_index;
            console::progress::set_file(file_index, shown);
        }

        fs::path dest;
        if (!host_path(out_root, e.path, dest)) {
            console::error("Skipped " + shown + ": unsafe or unsupported file name");
            failures.push_back(shown + ": unsafe or unsupported file name");
            if (!e.is_directory()) console::progress::advance(e.size);
            continue;
        }

        if (e.is_directory()) {
            console::debug("Creating directory " + shown + "/");
            fs::create_directories(dest, ec);
            if (ec) {
                console::error("Cannot create directory " + to_utf8(dest) + ": " + ec.message());
                failures.push_back(shown + "/: " + ec.message());
            }
            continue;
        }

        console::info(format("[%*llu/%llu] %s (%s)", width, static_cast<unsigned long long>(file_index),
                             static_cast<unsigned long long>(file_count), shown.c_str(),
                             format_bytes(e.size).c_str()));
        console::debug(format("  sector %u, image offset 0x%llX -> %s", e.sector,
                              static_cast<unsigned long long>(
                                  img.partition_offset() + uint64_t{e.sector} * xdvdfs::kSectorSize),
                              to_utf8(dest).c_str()));

        fs::create_directories(dest.parent_path(), ec);
        std::ofstream out(dest, std::ios::binary | std::ios::trunc);
        if (!out) {
            console::error("Cannot create " + to_utf8(dest));
            failures.push_back(shown + ": cannot create output file");
            console::progress::advance(e.size);
            continue;
        }

        uint64_t file_done = 0;
        const bool ok = img.read_file(
            e,
            [&](const char* data, size_t len) {
                if (g_interrupted) return false;
                out.write(data, static_cast<std::streamsize>(len));
                if (!out) return false;
                file_done += len;
                console::progress::advance(len);
                return true;
            },
            error);
        out.close();

        if (g_interrupted) {
            remove_partial(dest);
            break;
        }
        if (!ok || !out) {
            const std::string why = !ok ? error : "write failed (disk full?)";
            console::error(shown + ": " + why);
            failures.push_back(shown + ": " + why);
            console::progress::advance(e.size - file_done);  // keep the total consistent
            remove_partial(dest);
            continue;
        }
        ++written_files;
        written_bytes += e.size;
    }
    console::progress::end();
    std::signal(SIGINT, SIG_DFL);

    const double secs = console::elapsed_seconds();
    const std::string rate =
        secs > 0 ? format_bytes(static_cast<uint64_t>(written_bytes / secs)) + "/s" : "-";
    const std::string summary = format(
        "%llu of %llu files (%s) in %s (%s)", static_cast<unsigned long long>(written_files),
        static_cast<unsigned long long>(file_count), format_bytes(written_bytes).c_str(),
        console::format_duration(secs).c_str(), rate.c_str());

    if (g_interrupted) {
        console::warn("Interrupted: extracted " + summary);
        return 130;
    }
    if (!failures.empty()) {
        console::error(format("Finished with %zu error(s): extracted ", failures.size()) + summary);
        for (const auto& f : failures) console::error("  " + f);
        return 1;
    }
    console::success("Extracted " + summary + ", no errors");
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
            else if (arg_is(a, "-l") || arg_is(a, "--list")) opt.list = true;
            else if (arg_is(a, "-i") || arg_is(a, "--info")) opt.info = true;
            else if (arg_is(a, "-f") || arg_is(a, "--force")) opt.force = true;
            else if (arg_is(a, "-v") || arg_is(a, "--verbose")) opt.console.verbose = true;
            else if (arg_is(a, "-q") || arg_is(a, "--quiet")) opt.console.quiet = true;
            else if (arg_is(a, "--no-progress")) opt.console.progress = false;
            else if (arg_is(a, "--no-color")) opt.console.color = false;
            else if (arg_is(a, "--version")) {
                std::printf("xiso-extractor %s\n", kVersion);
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
    opt.image = positional[0];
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
