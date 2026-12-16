// program.hpp - parses an XDK shader container (0x102A0E00 / 0x102A0E01).
//
// Layout of this XDK's containers (all big-endian), from Saints Row's shaders
// and its D3D code (0x825D11B8 reads the shader info):
//
//   +0x00  magic: 0x102A0E00 pixel shader, 0x102A0E01 vertex shader
//   +0x04  virtual size: everything up to the microcode
//   +0x08  physical size: the microcode, which follows
//   +0x0C  offset of the literal constants, 0 if the shader has none
//   +0x10  offset of the constant table: a size word, then a standard
//          D3DXSHADER_CONSTANTTABLE whose offsets are relative to it
//   +0x14  offset of the shader info
//
// Shader info:
//   +0x00  SQ_PROGRAM_CNTL as the GPU takes it (register count, exports)
//   +0x10  interpolator count in bits 5-9
//   vertex shaders:
//     +0x18  index of the first vertex element in the array at +0x28
//     +0x1C  vertex element count
//     +0x28  array: vertex elements {fetch address:12, usage:4, index:4},
//            then one interpolator {index:4, usage:4, export register:4}
//            per interpolator
//   pixel shaders:
//     +0x1C  outputs: bit 0-3 colour 0-3, bit 4 depth
//     +0x20  interpolators {index:4, usage:4, register:4}
//
// Literal constants (def c#): a 5-word header whose last word is the byte
// size of what follows; an empty list ended by a 0 word; then entries
// {address:16, count:16} each followed by `count` 32-bit values, ended by a
// 0 word. A float register's address is 0x300 + 16 * register, pixel shader
// registers counting from 256.
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <map>
#include <string>
#include <vector>

namespace xenos {

// D3DDECLUSAGE.
enum class Usage : uint8_t {
    Position = 0,
    BlendWeight = 1,
    BlendIndices = 2,
    Normal = 3,
    PointSize = 4,
    TexCoord = 5,
    Tangent = 6,
    Binormal = 7,
    TessFactor = 8,
    PositionT = 9,
    Color = 10,
    Fog = 11,
    Depth = 12,
    Sample = 13,
};

// The HLSL semantic name, e.g. "TEXCOORD"; nullptr for an unknown usage.
const char* semantic(Usage usage);

struct VertexElement {
    uint32_t address;  // instruction slot of the vertex fetch that reads it
    Usage usage;
    uint32_t index;
};

struct Interpolator {
    Usage usage;
    uint32_t index;
    uint32_t reg;  // vertex shader: export register; pixel shader: input register
};

// D3DXREGISTER_SET.
enum class RegisterSet : uint16_t { Bool = 0, Int4 = 1, Float4 = 2, Sampler = 3 };

struct Constant {
    std::string name;
    RegisterSet set;
    uint32_t index;  // first register
    uint32_t count;  // registers
};

enum PixelOutputs : uint32_t {
    kOutputColor0 = 0x1,
    kOutputColor1 = 0x2,
    kOutputColor2 = 0x4,
    kOutputColor3 = 0x8,
    kOutputDepth = 0x10,
};

struct Program {
    bool pixel = false;
    uint32_t program_cntl = 0;
    uint32_t register_count = 0;  // temporaries the GPU allocates
    std::vector<VertexElement> vertex_elements;
    std::vector<Interpolator> interpolators;
    uint32_t outputs = 0;  // PixelOutputs, pixel shaders only
    std::vector<Constant> constants;
    std::map<uint32_t, std::array<uint32_t, 4>> literals;  // float register (0-255) -> bits
    std::vector<uint32_t> microcode;                       // 32-bit words, in host order
};

// Parses the container in `data[0, size)`.
bool parse(const uint8_t* data, size_t size, Program& out, std::string& error);

}  // namespace xenos
