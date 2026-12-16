// commands.hpp - shader-recomp's commands; each returns the exit status.
#pragma once

#include <filesystem>
#include <string>

namespace xenos {
struct Program;
}

// Copies every shader out of the packages in <game dir>/packfiles.
int run_extract(const std::filesystem::path& game_dir, const std::filesystem::path& output, bool force);

// Prints a shader container's microcode.
int run_disasm(const std::filesystem::path& shader);

// Translates every shader container under `input` to HLSL in `output`.
int run_hlsl(const std::filesystem::path& input, const std::filesystem::path& output, bool force);

// Compiles every translated shader in `input` to SPIR-V in `output` with the
// DXC executable `dxc`.
int run_spirv(const std::filesystem::path& dxc, const std::filesystem::path& input,
              const std::filesystem::path& output, bool force);

// A shader's header as comment lines: inputs, interpolators, constants.
std::string describe(const xenos::Program& program);
