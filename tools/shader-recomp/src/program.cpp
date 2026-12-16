// program.cpp - see program.hpp.
#include "program.hpp"

#include "bytes.hpp"

#include <cstring>

namespace xenos {
namespace {

constexpr uint32_t kMagic = 0x102A0E00;
constexpr uint32_t kHeaderSize = 0x18;
constexpr uint32_t kConstantInfoSize = 20;
constexpr uint32_t kLiteralHeaderSize = 0x14;
constexpr uint32_t kFloatLiteralBase = 0x300;
constexpr uint32_t kMaxInterpolators = 16;

// Bounds-checked reads from the virtual part.
class Reader {
public:
    Reader(const uint8_t* data, size_t size) : data_(data), size_(size) {}

    bool word(size_t offset, uint32_t& out) const {
        if (offset > size_ || size_ - offset < 4) return false;
        out = be32(data_ + offset);
        return true;
    }
    bool half(size_t offset, uint16_t& out) const {
        if (offset > size_ || size_ - offset < 2) return false;
        out = be16(data_ + offset);
        return true;
    }
    bool string(size_t offset, std::string& out) const {
        if (offset >= size_) return false;
        const void* end = std::memchr(data_ + offset, 0, size_ - offset);
        if (!end) return false;
        out.assign(reinterpret_cast<const char*>(data_ + offset), static_cast<const char*>(end));
        return true;
    }

private:
    const uint8_t* data_;
    size_t size_;
};

bool fail(std::string& error, const std::string& message) {
    error = message;
    return false;
}

bool parse_constants(const Reader& r, uint32_t offset, Program& out, std::string& error) {
    const uint32_t table = offset + 4;  // after the container's size word
    uint32_t count = 0, info = 0;
    if (!r.word(table + 12, count) || !r.word(table + 16, info))
        return fail(error, "the constant table is outside the shader");
    for (uint32_t i = 0; i < count; ++i) {
        const uint32_t c = table + info + i * kConstantInfoSize;
        uint32_t name = 0;
        uint16_t set = 0, index = 0, registers = 0;
        if (!r.word(c, name) || !r.half(c + 4, set) || !r.half(c + 6, index) || !r.half(c + 8, registers))
            return fail(error, "a constant is outside the shader");
        Constant constant;
        if (!r.string(table + name, constant.name)) return fail(error, "a constant's name is outside the shader");
        if (set > 3) return fail(error, "constant " + constant.name + " has an unknown register set");
        constant.set = static_cast<RegisterSet>(set);
        constant.index = index;
        constant.count = registers;
        out.constants.push_back(std::move(constant));
    }
    return true;
}

bool parse_literals(const Reader& r, uint32_t offset, Program& out, std::string& error) {
    uint32_t size = 0;
    if (!r.word(offset + 0x10, size)) return fail(error, "the literal constants are outside the shader");
    const uint32_t start = offset + kLiteralHeaderSize;
    uint32_t pos = start, word = 0;

    // The first list has always been empty in this game's shaders; what its
    // entries look like is unknown.
    if (!r.word(pos, word)) return fail(error, "the literal constants are cut short");
    if (word != 0) return fail(error, "unsupported literal constants (first list not empty)");
    pos += 4;

    for (;;) {
        if (!r.word(pos, word)) return fail(error, "the literal constants are cut short");
        pos += 4;
        if (word == 0) break;
        const uint32_t address = word >> 16, count = word & 0xFFFF;
        if (address < kFloatLiteralBase || (address - kFloatLiteralBase) % 16 != 0 || count % 4 != 0)
            return fail(error, "unsupported literal constant at address " + std::to_string(address));
        uint32_t reg = (address - kFloatLiteralBase) / 16;
        if (out.pixel) {
            if (reg < 256) return fail(error, "a pixel shader literal is in the vertex shader registers");
            reg -= 256;
        }
        for (uint32_t i = 0; i < count / 4; ++i, ++reg) {
            if (reg > 255) return fail(error, "a literal constant is past register 255");
            std::array<uint32_t, 4> value{};
            for (uint32_t& v : value) {
                if (!r.word(pos, v)) return fail(error, "the literal constants are cut short");
                pos += 4;
            }
            out.literals[reg] = value;
        }
    }
    if (pos - start != size) return fail(error, "the literal constants do not fill their block");
    return true;
}

bool parse_interpolator(uint32_t value, Interpolator& out, std::string& error) {
    out.index = value & 0xF;
    out.usage = static_cast<Usage>((value >> 4) & 0xF);
    out.reg = (value >> 8) & 0xF;
    if (!semantic(out.usage)) return fail(error, "an interpolator has an unknown usage");
    return true;
}

bool parse_info(const Reader& r, uint32_t info, Program& out, std::string& error) {
    uint32_t interpolator_info = 0;
    if (!r.word(info, out.program_cntl) || !r.word(info + 0x10, interpolator_info))
        return fail(error, "the shader info is outside the shader");
    // SQ_PROGRAM_CNTL: VS_NUM_REG in bits 0-5, PS_NUM_REG in bits 8-13, each
    // one less than the registers allocated.
    out.register_count = ((out.pixel ? out.program_cntl >> 8 : out.program_cntl) & 0x3F) + 1;
    if (out.pixel && (out.program_cntl & (1u << 18)))
        return fail(error, "the pixel shader uses the generated position input (PARAM_GEN), not yet supported");

    const uint32_t interpolators = (interpolator_info >> 5) & 0x1F;
    if (interpolators > kMaxInterpolators) return fail(error, "more than 16 interpolators");

    uint32_t list = 0;
    if (out.pixel) {
        if (!r.word(info + 0x1C, out.outputs)) return fail(error, "the shader info is outside the shader");
        list = info + 0x20;
    } else {
        uint32_t first = 0, elements = 0;
        if (!r.word(info + 0x18, first) || !r.word(info + 0x1C, elements))
            return fail(error, "the shader info is outside the shader");
        const uint32_t array = info + 0x28 + first * 4;
        for (uint32_t i = 0; i < elements; ++i) {
            uint32_t value = 0;
            if (!r.word(array + i * 4, value)) return fail(error, "a vertex element is outside the shader");
            VertexElement e{value & 0xFFF, static_cast<Usage>((value >> 12) & 0xF), (value >> 16) & 0xF};
            if (!semantic(e.usage)) return fail(error, "a vertex element has an unknown usage");
            out.vertex_elements.push_back(e);
        }
        list = array + elements * 4;
    }
    for (uint32_t i = 0; i < interpolators; ++i) {
        uint32_t value = 0;
        Interpolator interpolator;
        if (!r.word(list + i * 4, value)) return fail(error, "an interpolator is outside the shader");
        if (!parse_interpolator(value, interpolator, error)) return false;
        out.interpolators.push_back(interpolator);
    }
    return true;
}

}  // namespace

const char* semantic(Usage usage) {
    static constexpr const char* kNames[] = {"POSITION", "BLENDWEIGHT", "BLENDINDICES", "NORMAL",    "PSIZE",
                                             "TEXCOORD", "TANGENT",     "BINORMAL",     "TESSFACTOR", "POSITIONT",
                                             "COLOR",    "FOG",         "DEPTH",        "SAMPLE"};
    const auto i = static_cast<size_t>(usage);
    return i < sizeof(kNames) / sizeof(kNames[0]) ? kNames[i] : nullptr;
}

bool parse(const uint8_t* data, size_t size, Program& out, std::string& error) {
    out = Program{};
    if (size < kHeaderSize) return fail(error, "too small for a shader container");
    const uint32_t magic = be32(data);
    if ((magic & ~1u) != kMagic) return fail(error, "not a shader container");
    out.pixel = (magic & 1) == 0;
    const uint32_t virtual_size = be32(data + 4), physical_size = be32(data + 8);
    if (virtual_size < kHeaderSize || size - virtual_size != physical_size)
        return fail(error, "the container's sizes do not match its length");
    if (physical_size % 12 != 0) return fail(error, "the microcode is not a whole number of instructions");

    const Reader r(data, virtual_size);
    const uint32_t literals = be32(data + 0x0C), constants = be32(data + 0x10), info = be32(data + 0x14);
    if (constants == 0 || info == 0) return fail(error, "the container has no constant table or shader info");
    if (!parse_constants(r, constants, out, error) || !parse_info(r, info, out, error)) return false;
    if (literals != 0 && !parse_literals(r, literals, out, error)) return false;

    out.microcode.resize(physical_size / 4);
    for (size_t i = 0; i < out.microcode.size(); ++i) out.microcode[i] = be32(data + virtual_size + i * 4);
    return true;
}

}  // namespace xenos
