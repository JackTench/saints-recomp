// shader-recomp - extracts Saints Row's compiled shaders, translates them to
// HLSL and compiles that to SPIR-V with DXC.
//
// Builds on Linux and Windows with only the C++17 standard library.
#include "commands.hpp"
#include "console.hpp"
#include "util.hpp"

#include <cstdio>
#include <filesystem>
#include <string>
#include <vector>

namespace fs = std::filesystem;

namespace {

constexpr const char* kVersion = "0.4.0";

void print_usage(FILE* f) {
    std::fputs(
        "Usage: shader-recomp <command> [options] <arguments>\n"
        "\n"
        "Commands:\n"
        "  extract <game dir> [output dir]\n"
        "      Extracts every compiled shader from the packages in <game dir>/packfiles\n"
        "      (the extracted disc) into the output directory, <game dir>/shaders by\n"
        "      default:\n"
        "        effects/<effect>/NN.vso|.pso   the shaders of each .fxo_xbox2 effect,\n"
        "                                       in the order the effect stores them\n"
        "        loose/<name>.vso|.pso          the game's standalone shader files\n"
        "      Each file is one XDK shader container: header, constant table, then the\n"
        "      Xenos microcode. Vertex shaders are .vso, pixel shaders .pso.\n"
        "\n"
        "  hlsl <shader dir> <output dir>\n"
        "      Translates every shader container under <shader dir> (the output of\n"
        "      extract) to HLSL. Each distinct shader is written once, named by the\n"
        "      XXH64 hash of its container: <hash>.vs.hlsl or <hash>.ps.hlsl, next to\n"
        "      xenos.hlsli, the header they include, and index.txt, which lists every\n"
        "      shader (translated or skipped) with the files it came from.\n"
        "\n"
        "  spirv <dxc> <hlsl dir> <output dir>\n"
        "      Compiles every shader the hlsl command wrote to SPIR-V for Vulkan 1.2,\n"
        "      running the DXC executable <dxc> once per shader on every core:\n"
        "      <hash>.vs.spv or <hash>.ps.spv, and a copy of index.txt. Warnings\n"
        "      are errors; a shader that fails leaves DXC's output in <hash>.vs.log\n"
        "      or <hash>.ps.log.\n"
        "\n"
        "  disasm <shader file>\n"
        "      Prints a shader container's header and microcode.\n"
        "\n"
        "Options:\n"
        "  -f, --force        write into a non-empty output directory, overwriting files\n"
        "  -v, --verbose      log each file read and written\n"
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

// Compares a native argument string against an ASCII literal.
template <typename CharT>
bool arg_is(const std::basic_string<CharT>& arg, const char* lit) {
    size_t i = 0;
    for (; lit[i]; ++i)
        if (i >= arg.size() || arg[i] != static_cast<CharT>(lit[i])) return false;
    return i == arg.size();
}

int bad_usage(const char* message) {
    std::fprintf(stderr, "error: %s\n\n", message);
    print_usage(stderr);
    return 2;
}

template <typename CharT>
int main_impl(int argc, CharT** argv) {
    console::Config config;
    bool force = false;
    std::vector<std::basic_string<CharT>> positional;
    bool options_done = false;
    for (int i = 1; i < argc; ++i) {
        const std::basic_string<CharT> a = argv[i];
        if (!options_done && a.size() > 1 && a[0] == '-') {
            if (arg_is(a, "--")) options_done = true;
            else if (arg_is(a, "-f") || arg_is(a, "--force")) force = true;
            else if (arg_is(a, "-v") || arg_is(a, "--verbose")) config.verbose = true;
            else if (arg_is(a, "-q") || arg_is(a, "--quiet")) config.quiet = true;
            else if (arg_is(a, "--no-progress")) config.progress = false;
            else if (arg_is(a, "--no-color")) config.color = false;
            else if (arg_is(a, "--version")) {
                std::printf("shader-recomp %s\n", kVersion);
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
            positional.push_back(a);
        }
    }
    if (positional.empty()) return bad_usage("no command given");
    const auto& command = positional[0];
    const size_t args = positional.size() - 1;
    auto arg = [&](size_t i) { return fs::path(positional[i + 1]); };

    console::init(config);
    try {
        if (arg_is(command, "extract")) {
            if (args < 1 || args > 2) return bad_usage("extract takes <game dir> [output dir]");
            console::info(console::format("shader-recomp %s", kVersion));
            return run_extract(arg(0), args == 2 ? arg(1) : arg(0) / "shaders", force);
        }
        if (arg_is(command, "hlsl")) {
            if (args != 2) return bad_usage("hlsl takes <shader dir> <output dir>");
            console::info(console::format("shader-recomp %s", kVersion));
            return run_hlsl(arg(0), arg(1), force);
        }
        if (arg_is(command, "spirv")) {
            if (args != 3) return bad_usage("spirv takes <dxc> <hlsl dir> <output dir>");
            console::info(console::format("shader-recomp %s", kVersion));
            return run_spirv(arg(0), arg(1), arg(2), force);
        }
        if (arg_is(command, "disasm")) {
            if (args != 1) return bad_usage("disasm takes <shader file>");
            return run_disasm(arg(0));
        }
        return bad_usage("unknown command");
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
