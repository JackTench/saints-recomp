// shader.hpp - finds the compiled shaders in Saints Row's shader files.
//
// Shaders are XDK shader containers, all big-endian:
//   +0x00  magic: 0x102A0E00 pixel shader (ps_3_0), 0x102A0E01 vertex shader (vs_3_0)
//   +0x04  virtual size: this header plus the D3DX constant table (names,
//          registers, defaults)
//   +0x08  physical size: the Xenos microcode, which follows the virtual part
//
// They come in two kinds of file:
//   .vso / .pso   one bare container
//   .fxo_xbox2    an effect: a Volition header (magic 0x4B42A1EE, version 2)
//                 and tables of techniques and passes, then every container
//                 the effect uses, each on a 16-byte boundary, to the end of
//                 the file
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace shader {

enum class Type { Pixel, Vertex };

struct Container {
    Type type = Type::Pixel;
    size_t offset = 0;  // in the file it was found in
    uint32_t virtual_size = 0;
    uint32_t physical_size = 0;

    size_t size() const { return size_t{virtual_size} + physical_size; }
    size_t microcode_offset() const { return offset + virtual_size; }
};

// The extension a bare container of this type has in the game's files.
const char* extension(Type type);

// Reads the container at `offset` in `data`, checking it lies within it.
bool parse_container(const std::vector<uint8_t>& data, size_t offset, Container& out, std::string& error);

// Reads a .vso/.pso file: one container, filling the file.
bool parse_bare(const std::vector<uint8_t>& data, Container& out, std::string& error);

// Finds every container of a .fxo_xbox2 effect, in file order.
bool parse_effect(const std::vector<uint8_t>& data, std::vector<Container>& out, std::string& error);

}  // namespace shader
