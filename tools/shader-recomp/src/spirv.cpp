// spirv.cpp - the spirv command: compiles the translated HLSL with DXC.
//
// DXC runs as a separate program, one per shader, on as many threads as the
// machine has, so the tool itself needs nothing beyond the standard library.
// DXC validates the SPIR-V it writes; warnings are errors (-WX).
#include "commands.hpp"

#include "console.hpp"
#include "hlsl.hpp"
#include "util.hpp"

#include <algorithm>
#include <atomic>
#include <cstdlib>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

namespace fs = std::filesystem;
using console::format;

namespace {

constexpr const char* kTargetEnv = "vulkan1.2";
constexpr size_t kFailuresShown = 5;

#ifdef _WIN32
using Command = std::wstring;
Command native(const fs::path& p) { return L"\"" + p.wstring() + L"\""; }
Command native(const char* s) { return std::wstring(s, s + std::char_traits<char>::length(s)); }  // ASCII
#else
using Command = std::string;
// Single-quoted for sh: a quote inside becomes '\''.
Command native(const fs::path& p) {
    std::string out = "'";
    for (char c : p.string()) out += c == '\'' ? std::string("'\\''") : std::string(1, c);
    return out + "'";
}
Command native(const char* s) { return s; }
#endif

// Runs a command line through the shell; true if it exited with status 0.
bool run_command(const Command& command) {
#ifdef _WIN32
    // cmd /c strips one pair of quotes around the whole line.
    return _wsystem((L"\"" + command + L"\"").c_str()) == 0;
#else
    return std::system(command.c_str()) == 0;
#endif
}

struct Job {
    fs::path source;
    fs::path output;
    bool pixel;
    uint64_t size;
};

}  // namespace

int run_spirv(const fs::path& dxc_path, const fs::path& input, const fs::path& output, bool force) {
    std::error_code ec;
    const fs::path dxc = fs::absolute(dxc_path, ec);
    if (ec || !fs::is_regular_file(dxc, ec)) {
        console::error("DXC not found at " + to_utf8(dxc));
        return 1;
    }
    if (!fs::is_regular_file(input / hlsl::kHeaderName, ec) || !fs::is_regular_file(input / hlsl::kIndexName, ec)) {
        console::error(to_utf8(input) + " has no " + hlsl::kHeaderName + " or " + hlsl::kIndexName +
                       " (is it the output of the hlsl command? rerun it if it is older)");
        return 1;
    }
    if (!force && dir_is_nonempty(output)) {
        console::error("Output " + to_utf8(output) + " is not empty (use --force to write into it anyway)");
        return 1;
    }
    fs::create_directories(output, ec);
    if (ec) {
        console::error("Cannot create " + to_utf8(output) + ": " + ec.message());
        return 1;
    }

    std::vector<Job> jobs;
    uint64_t total_bytes = 0;
    for (const auto& item : fs::directory_iterator(input, ec)) {
        const std::string name = item.path().filename().string();
        const bool vertex = ends_with(name, ".vs.hlsl"), pixel = ends_with(name, ".ps.hlsl");
        if (!item.is_regular_file() || (!vertex && !pixel)) continue;
        const std::string stem = name.substr(0, name.size() - std::string(".hlsl").size());
        const uint64_t size = item.file_size(ec);
        jobs.push_back({item.path(), output / (stem + ".spv"), pixel, size});
        total_bytes += size;
    }
    if (ec) {
        console::error("Cannot list " + to_utf8(input) + ": " + ec.message());
        return 1;
    }
    if (jobs.empty()) {
        console::error("No translated shaders in " + to_utf8(input));
        return 1;
    }
    std::sort(jobs.begin(), jobs.end(), [](const Job& a, const Job& b) { return a.source < b.source; });

    const unsigned threads = std::max(1u, std::min<unsigned>(std::thread::hardware_concurrency(), 64));
    console::info(format("Compiling %zu shaders to SPIR-V (%s) with %s on %u threads", jobs.size(), kTargetEnv,
                         to_utf8(dxc).c_str(), threads));

    std::atomic<size_t> next{0};
    std::mutex mutex;  // guards the console and `failures`
    std::vector<std::pair<std::string, std::string>> failures;  // shader, DXC's output
    size_t done = 0;
    console::progress::begin(total_bytes, jobs.size());

    auto work = [&] {
        for (size_t i; (i = next++) < jobs.size();) {
            const Job& job = jobs[i];
            const fs::path log = fs::path(job.output).replace_extension(".log");
            const Command command = native(dxc) + native(" -spirv -fspv-target-env=") + native(kTargetEnv) +
                                    native(job.pixel ? " -T ps_6_0" : " -T vs_6_0") +
                                    native(" -E main -O3 -WX -I ") + native(input) + native(" -Fo ") +
                                    native(job.output) + native(" ") + native(job.source) + native(" > ") +
                                    native(log) + native(" 2>&1");
            const bool ok = run_command(command);
            std::string messages;
            if (!ok) {
                std::vector<uint8_t> text;
                std::error_code ignored;
                if (fs::exists(log, ignored) && read_file(log, text)) messages.assign(text.begin(), text.end());
                fs::remove(job.output, ignored);
            }
            std::error_code ignored;
            if (ok) fs::remove(log, ignored);

            std::lock_guard<std::mutex> lock(mutex);
            console::progress::set_file(++done, job.source.filename().string());
            console::progress::advance(job.size);
            if (!ok) failures.emplace_back(job.source.filename().string(), messages);
        }
    };
    std::vector<std::thread> pool;
    for (unsigned t = 0; t < threads; ++t) pool.emplace_back(work);
    for (std::thread& t : pool) t.join();
    console::progress::end();

    if (!failures.empty()) {
        std::sort(failures.begin(), failures.end());
        for (size_t i = 0; i < failures.size() && i < kFailuresShown; ++i)
            console::error(failures[i].first + " failed to compile:\n" + failures[i].second);
        console::error(format("%zu of %zu shaders failed to compile (their DXC output is in %s/*.log)",
                              failures.size(), jobs.size(), to_utf8(output).c_str()));
        return 1;
    }
    // The runtime names shaders from the index; it is copied, so the SPIR-V
    // directory stands on its own.
    {
        std::error_code copy_error;
        fs::copy_file(input / hlsl::kIndexName, output / hlsl::kIndexName, fs::copy_options::overwrite_existing,
                      copy_error);
        if (copy_error) {
            console::error("Cannot copy " + to_utf8(input / hlsl::kIndexName) + ": " + copy_error.message());
            return 1;
        }
    }
    console::success(format("Compiled %zu shaders to %s in %s", jobs.size(), to_utf8(output).c_str(),
                            console::format_duration(console::elapsed_seconds()).c_str()));
    return 0;
}
