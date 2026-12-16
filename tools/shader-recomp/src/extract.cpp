// extract.cpp - the extract command: copies every shader out of the game's packages.
#include "commands.hpp"

#include "console.hpp"
#include "shader.hpp"
#include "util.hpp"
#include "vpp.hpp"

#include <algorithm>
#include <map>
#include <memory>
#include <string>
#include <unordered_set>
#include <vector>

namespace fs = std::filesystem;
using console::format;
using console::format_bytes;

namespace {

constexpr const char* kPackageExtension = ".vpp_xbox2";
constexpr const char* kEffectExtension = ".fxo_xbox2";

enum class Kind { Effect, Bare };

// What kind of shader file an entry is, if any, from its name.
bool shader_kind(const std::string& name, Kind& kind) {
    const std::string n = lower(name);
    if (ends_with(n, kEffectExtension)) kind = Kind::Effect;
    else if (ends_with(n, ".vso") || ends_with(n, ".pso")) kind = Kind::Bare;
    else return false;
    return true;
}

// Entry names become file names, so they must be plain names.
bool safe_name(const std::string& name) {
    return !name.empty() && name != "." && name != ".." && name.find_first_of("/\\:") == std::string::npos;
}

struct Source {
    vpp::Package* package;
    fs::path package_path;
    size_t entry;
    Kind kind;
};

struct Totals {
    size_t effects = 0;
    size_t bare = 0;
    size_t containers[2] = {};  // by shader::Type
    std::unordered_set<std::string> microcode[2];
    uint64_t bytes = 0;

    void add(const std::vector<uint8_t>& data, const shader::Container& c) {
        const int t = static_cast<int>(c.type);
        ++containers[t];
        const auto* code = reinterpret_cast<const char*>(&data[c.microcode_offset()]);
        microcode[t].emplace(code, c.physical_size);
        bytes += c.size();
    }
};

const char* type_name(shader::Type t) { return t == shader::Type::Vertex ? "vertex" : "pixel"; }

// Writes the shaders of one file; returns false after logging an error.
bool extract(const Source& src, const std::string& name, const std::vector<uint8_t>& data, const fs::path& out,
             Totals& totals) {
    std::string error;
    if (src.kind == Kind::Bare) {
        shader::Container c;
        if (!shader::parse_bare(data, c, error)) {
            console::error(name + ": " + error);
            return false;
        }
        const std::string ext = lower(fs::path(name).extension().string());
        if (ext != shader::extension(c.type)) {
            console::error(name + " holds a " + type_name(c.type) + " shader, not what its extension says");
            return false;
        }
        totals.add(data, c);
        ++totals.bare;
        return write_file(out / "loose" / name, data.data(), data.size());
    }

    std::vector<shader::Container> containers;
    if (!shader::parse_effect(data, containers, error)) {
        console::error(name + ": " + error);
        return false;
    }
    const fs::path dir = out / "effects" / name.substr(0, name.size() - std::string(kEffectExtension).size());
    console::debug(format("%s: %zu shaders", name.c_str(), containers.size()));
    for (size_t i = 0; i < containers.size(); ++i) {
        const shader::Container& c = containers[i];
        totals.add(data, c);
        const fs::path file = dir / (format("%02zu", i) + shader::extension(c.type));
        if (!write_file(file, &data[c.offset], c.size())) return false;
    }
    ++totals.effects;
    return true;
}

}  // namespace

int run_extract(const fs::path& input, const fs::path& output, bool force) {
    const fs::path packfiles = input / "packfiles";
    std::error_code ec;
    if (!fs::is_directory(packfiles, ec)) {
        console::error(to_utf8(packfiles) + " is not a directory (is " + to_utf8(input) +
                       " the extracted disc?)");
        return 1;
    }
    const fs::path out = output.empty() ? input / "shaders" : output;
    if (!force && dir_is_nonempty(out)) {
        console::error("Output " + to_utf8(out) + " is not empty (use --force to extract into it anyway)");
        return 1;
    }

    // Every package, in name order so duplicates resolve the same way each run.
    std::vector<fs::path> paths;
    for (const auto& item : fs::directory_iterator(packfiles, ec))
        if (item.is_regular_file() && lower(item.path().extension().string()) == kPackageExtension)
            paths.push_back(item.path());
    if (ec) {
        console::error("Cannot list " + to_utf8(packfiles) + ": " + ec.message());
        return 1;
    }
    std::sort(paths.begin(), paths.end());
    console::info(format("Searching %zu packages in %s", paths.size(), to_utf8(packfiles).c_str()));

    std::vector<std::unique_ptr<vpp::Package>> packages;
    std::vector<Source> sources;
    uint64_t total_bytes = 0;
    for (const fs::path& path : paths) {
        auto package = std::make_unique<vpp::Package>();
        std::string error;
        if (!package->open(path, error)) {
            console::error(to_utf8(path.filename()) + ": " + error);
            return 1;
        }
        size_t found = 0;
        for (size_t i = 0; i < package->entries().size(); ++i) {
            Kind kind;
            const vpp::Entry& e = package->entries()[i];
            if (!shader_kind(e.name, kind)) continue;
            if (!safe_name(e.name)) {
                console::error(to_utf8(path.filename()) + ": the entry name \"" + e.name + "\" is not a plain file name");
                return 1;
            }
            sources.push_back({package.get(), path, i, kind});
            total_bytes += e.size;
            ++found;
        }
        if (found) console::debug(format("%s: %zu shader files", to_utf8(path.filename()).c_str(), found));
        packages.push_back(std::move(package));
    }
    if (sources.empty()) {
        console::error("No shader files found");
        return 1;
    }

    // The same file can be in more than one package; it is written once, and
    // must be identical everywhere.
    std::map<std::string, std::pair<fs::path, std::vector<uint8_t>>> seen;
    Totals totals;
    size_t duplicates = 0;
    bool ok = true;
    console::progress::begin(total_bytes, sources.size());
    for (size_t i = 0; i < sources.size() && ok; ++i) {
        const Source& src = sources[i];
        const vpp::Entry& e = src.package->entries()[src.entry];
        console::progress::set_file(i + 1, e.name);
        std::vector<uint8_t> data;
        std::string error;
        if (!src.package->read(src.entry, data, error)) {
            console::error(to_utf8(src.package_path.filename()) + ": " + e.name + ": " + error);
            ok = false;
            break;
        }
        console::progress::advance(e.size);

        const auto [it, fresh] = seen.try_emplace(lower(e.name), src.package_path, std::vector<uint8_t>());
        if (!fresh) {
            if (it->second.second != data) {
                console::error(e.name + " differs between " + to_utf8(it->second.first.filename()) + " and " +
                               to_utf8(src.package_path.filename()));
                ok = false;
            } else {
                console::debug(e.name + " in " + to_utf8(src.package_path.filename()) + " is a duplicate");
                ++duplicates;
            }
            continue;
        }
        ok = extract(src, e.name, data, out, totals);
        it->second.second = std::move(data);
    }
    console::progress::end();
    if (!ok) return 1;

    const auto vs = static_cast<int>(shader::Type::Vertex), ps = static_cast<int>(shader::Type::Pixel);
    console::info(format("%zu effects and %zu loose files (%zu duplicates skipped)", totals.effects, totals.bare,
                         duplicates));
    console::info(format("Vertex shaders: %zu, %zu unique", totals.containers[vs], totals.microcode[vs].size()));
    console::info(format("Pixel shaders:  %zu, %zu unique", totals.containers[ps], totals.microcode[ps].size()));
    console::success(format("Extracted %zu shaders (%s) to %s in %s", totals.containers[vs] + totals.containers[ps],
                            format_bytes(totals.bytes).c_str(), to_utf8(out).c_str(),
                            console::format_duration(console::elapsed_seconds()).c_str()));
    return 0;
}
