// hlsl.hpp - translates a Xenos shader to HLSL for DXC to compile to SPIR-V.
//
// The translation covers what Saints Row's shaders use; anything else is
// refused with a reason rather than translated wrongly:
//   - control flow: exec, conditional exec on a bool constant or the
//     predicate, alloc, nop (no loops, jumps or calls)
//   - every ALU vector and scalar operation, with constants indexed by a0
//   - vertex fetches of the unmodified vertex index (r0.x on entry), which
//     become ordinary vertex inputs
//   - 2D and cube texture fetches, getWeights, filter overrides to point
//
// How the generated code reaches the renderer's resources is defined in one
// place, the header returned by header() (written next to the shaders as
// xenos.hlsli).
#pragma once

#include "program.hpp"

#include <string>

namespace hlsl {

// Translates `program` to a complete HLSL file. `comment` is placed at the
// top (e.g. where the shader came from). Returns false with `error` set if
// the shader uses something the translator does not support.
bool translate(const xenos::Program& program, const std::string& comment, std::string& out, std::string& error);

// The shared header every translated shader includes.
const char* header();

// The header's file name.
constexpr const char* kHeaderName = "xenos.hlsli";

// The list of every shader the hlsl command saw, written beside the HLSL and
// copied beside the SPIR-V: hash, stage, translated or skipped, sources.
constexpr const char* kIndexName = "index.txt";

}  // namespace hlsl
