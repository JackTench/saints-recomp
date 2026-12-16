// disasm.cpp - the disasm command: prints what a shader container holds.
#include "commands.hpp"

#include "console.hpp"
#include "program.hpp"
#include "ucode.hpp"
#include "util.hpp"

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

using console::format;

namespace {

const char* set_name(xenos::RegisterSet set) {
    static const char* kNames[] = {"bool", "int", "float", "sampler"};
    return kNames[static_cast<int>(set)];
}

float as_float(uint32_t bits) {
    float f;
    std::memcpy(&f, &bits, sizeof(f));
    return f;
}

}  // namespace

std::string describe(const xenos::Program& p) {
    std::string out = format("; %s shader, %u registers, SQ_PROGRAM_CNTL 0x%08X\n", p.pixel ? "pixel" : "vertex",
                             p.register_count, p.program_cntl);
    for (const auto& e : p.vertex_elements)
        out += format("; input %s%u from the fetch at slot %u\n", xenos::semantic(e.usage), e.index, e.address);
    for (const auto& i : p.interpolators)
        out += format("; interpolator %s%u %s r%u\n", xenos::semantic(i.usage), i.index, p.pixel ? "in" : "from o",
                      i.reg);
    if (p.pixel) out += format("; outputs 0x%X\n", p.outputs);
    for (const auto& c : p.constants)
        out += format("; constant %s: %s %u, %u registers\n", c.name.c_str(), set_name(c.set), c.index, c.count);
    for (const auto& [reg, v] : p.literals)
        out += format("; literal c%u = (%g, %g, %g, %g)\n", reg, as_float(v[0]), as_float(v[1]), as_float(v[2]),
                      as_float(v[3]));
    return out;
}

int run_disasm(const std::filesystem::path& path) {
    std::vector<uint8_t> data;
    if (!read_file(path, data)) return 1;
    xenos::Program program;
    std::string error;
    if (!xenos::parse(data.data(), data.size(), program, error)) {
        console::error(to_utf8(path) + ": " + error);
        return 1;
    }
    std::fputs(describe(program).c_str(), stdout);
    std::fputs(ucode::disassemble(program.microcode, program.pixel).c_str(), stdout);
    return 0;
}
