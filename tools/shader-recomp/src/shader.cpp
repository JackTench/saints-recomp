// shader.cpp - see shader.hpp.
#include "shader.hpp"

namespace shader {
namespace {

constexpr uint32_t kContainerMagic = 0x102A0E00;  // low byte: 0 pixel, 1 vertex
constexpr uint32_t kContainerHeaderSize = 0x20;   // fields before the constant table
constexpr uint32_t kEffectMagic = 0x4B42A1EE;
constexpr uint32_t kEffectVersion = 2;
constexpr size_t kAlignment = 16;

uint32_t be32(const uint8_t* p) {
    return (uint32_t{p[0]} << 24) | (uint32_t{p[1]} << 16) | (uint32_t{p[2]} << 8) | p[3];
}

size_t align(size_t x) { return (x + kAlignment - 1) & ~(kAlignment - 1); }

bool is_container(const std::vector<uint8_t>& data, size_t offset) {
    return offset + 4 <= data.size() && (be32(&data[offset]) & ~1u) == kContainerMagic;
}

// Follows containers from `offset`, each on the next 16-byte boundary after
// the last, and succeeds only if they reach the end of the file exactly.
bool follow_chain(const std::vector<uint8_t>& data, size_t offset, std::vector<Container>& out) {
    out.clear();
    std::string ignored;
    for (;;) {
        Container c;
        if (!parse_container(data, offset, c, ignored)) return false;
        out.push_back(c);
        const size_t end = offset + c.size();
        if (end == data.size()) return true;
        offset = align(end);
    }
}

}  // namespace

const char* extension(Type type) { return type == Type::Vertex ? ".vso" : ".pso"; }

bool parse_container(const std::vector<uint8_t>& data, size_t offset, Container& out, std::string& error) {
    if (offset > data.size() || data.size() - offset < kContainerHeaderSize) {
        error = "too small for a shader container";
        return false;
    }
    const uint8_t* p = &data[offset];
    const uint32_t magic = be32(p);
    if ((magic & ~1u) != kContainerMagic) {
        error = "not a shader container (magic " + std::to_string(magic) + ")";
        return false;
    }
    out.type = (magic & 1) ? Type::Vertex : Type::Pixel;
    out.offset = offset;
    out.virtual_size = be32(p + 4);
    out.physical_size = be32(p + 8);
    if (out.virtual_size < kContainerHeaderSize || out.physical_size == 0) {
        error = "a shader container's sizes are invalid";
        return false;
    }
    if (out.size() > data.size() - offset) {
        error = "a shader container runs past the end of the file";
        return false;
    }
    return true;
}

bool parse_bare(const std::vector<uint8_t>& data, Container& out, std::string& error) {
    if (!parse_container(data, 0, out, error)) return false;
    if (out.size() != data.size()) {
        error = "the file holds more than one shader container";
        return false;
    }
    return true;
}

bool parse_effect(const std::vector<uint8_t>& data, std::vector<Container>& out, std::string& error) {
    if (data.size() < 8 || be32(&data[0]) != kEffectMagic) {
        error = "not a Volition effect (bad magic)";
        return false;
    }
    if (be32(&data[4]) != kEffectVersion) {
        error = "unsupported effect version " + std::to_string(be32(&data[4]));
        return false;
    }
    // The game's loader (0x82249E10) reaches the shaders by walking the
    // technique and pass tables; finding the first position from which the
    // containers run unbroken to the end of the file gives the same start
    // without depending on those tables' layout.
    for (size_t offset = kAlignment; offset < data.size(); offset += kAlignment)
        if (is_container(data, offset) && follow_chain(data, offset, out)) return true;
    out.clear();
    error = "no run of shader containers reaches the end of the file";
    return false;
}

}  // namespace shader
