// ucode.hpp - decodes Xenos shader microcode.
//
// The microcode is a run of 96-bit slots (three 32-bit words). The first
// slots hold the control-flow program, two 48-bit instructions per slot; the
// exec instructions in it name the slots that hold ALU and fetch
// instructions. Bit positions follow Xenia's ucode.h (src/xenia/gpu/ucode.h),
// as do the meanings documented here.
#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace ucode {

// ----------------------------------------------------------------------------
// Control flow

enum class CfOpcode : uint8_t {
    Nop = 0,
    Exec = 1,
    ExecEnd = 2,
    CondExec = 3,  // on a bool constant
    CondExecEnd = 4,
    CondExecPred = 5,  // on the predicate
    CondExecPredEnd = 6,
    LoopStart = 7,
    LoopEnd = 8,
    CondCall = 9,
    Return = 10,
    CondJmp = 11,
    Alloc = 12,
    CondExecPredClean = 13,  // on a bool constant
    CondExecPredCleanEnd = 14,
    MarkVsFetchDone = 15,
};

struct ControlFlow {
    CfOpcode opcode = CfOpcode::Nop;
    uint32_t address = 0;   // exec: first instruction slot; loops, jumps, calls: control-flow index
    uint32_t count = 0;     // exec: instructions
    uint32_t sequence = 0;  // exec: 2 bits per instruction, bit 0 set for a fetch
    uint32_t bool_index = 0;
    bool condition = false;
    uint32_t loop_id = 0;
    bool unconditional = false;  // jumps and calls
    bool predicated = false;     // jumps and calls: on the predicate rather than a bool
    bool predicated_break = false;
    uint32_t alloc_type = 0;
    uint32_t alloc_size = 0;

    bool is_exec() const;
    bool ends_program() const;   // an exec that ends the shader
    bool on_bool() const;        // an exec conditional on a bool constant
    bool on_predicate() const;   // an exec conditional on the predicate
};

// Reads the control-flow program: the instructions in the slots before the
// first one an exec runs.
bool read_control_flow(const std::vector<uint32_t>& microcode, std::vector<ControlFlow>& out, std::string& error);

// ----------------------------------------------------------------------------
// ALU

enum class VectorOpcode : uint8_t {
    Add = 0, Mul, Max, Min, Seq, Sgt, Sge, Sne, Frc, Trunc, Floor, Mad, CndEq, CndGe, CndGt, Dp4, Dp3, Dp2Add,
    Cube, Max4, SetpEqPush, SetpNePush, SetpGtPush, SetpGePush, KillEq, KillGt, KillGe, KillNe, Dst, MaxA,
};

enum class ScalarOpcode : uint8_t {
    Adds = 0, AddsPrev, Muls, MulsPrev, MulsPrev2, Maxs, Mins, Seqs, Sgts, Sges, Snes, Frcs, Truncs, Floors, Exp,
    Logc, Log, Rcpc, Rcpf, Rcp, Rsqc, Rsqf, Rsq, MaxAs, MaxAsf, Subs, SubsPrev, SetpEq, SetpNe, SetpGt, SetpGe,
    SetpInv, SetpPop, SetpClr, SetpRstr, KillsEq, KillsGt, KillsGe, KillsNe, KillsOne, Sqrt, Unknown41, Mulsc0,
    Mulsc1, Addsc0, Addsc1, Subsc0, Subsc1, Sin, Cos, RetainPrev,
};

struct Alu {
    uint32_t vector_dest, scalar_dest;
    bool vector_dest_relative, scalar_dest_relative;  // scalar_dest_relative: with export, zero the rest
    bool abs_constants;
    bool export_data;
    uint32_t vector_write_mask, scalar_write_mask;
    bool vector_saturate, scalar_saturate;
    ScalarOpcode scalar_opcode;
    VectorOpcode vector_opcode;
    uint32_t src_swizzle[3];  // A, B, C
    bool src_negate[3];
    uint32_t src_register[3];
    bool src_is_temp[3];
    bool predicated, predicate_condition;
    bool const_address_relative;  // relative constants use a0 rather than aL
    bool const_relative[2];       // first and second constant operand
};

Alu decode_alu(const uint32_t* words);

// How many of A, B, C a vector opcode reads.
int vector_operands(VectorOpcode op);

enum class ScalarForm {
    None,         // no operand (setp_clr, retain_prev)
    One,          // C.a
    Two,          // C.a, C.b
    WithPrev,     // C.a and the previous scalar result
    ConstantTemp  // a constant and a temporary register (mulsc, addsc, subsc)
};
ScalarForm scalar_form(ScalarOpcode op);

const char* vector_name(VectorOpcode op);
const char* scalar_name(ScalarOpcode op);  // nullptr for an invalid opcode

// One resolved ALU source operand.
struct Operand {
    bool temp = true;           // temporary register, else float constant
    uint32_t index = 0;
    bool relative = false;      // temp: index + aL; constant: index + a0 or aL
    bool relative_a0 = false;   // constant: relative to a0 rather than aL
    bool negate = false;
    bool abs = false;
    uint8_t swizzle[4] = {0, 1, 2, 3};  // component for x, y, z, w
};

// The vector operation's sources, in order (vector_operands of them).
std::vector<Operand> vector_sources(const Alu& alu);
// The scalar operation's sources: for One, WithPrev and Two the swizzle's
// x holds a and y holds b; for ConstantTemp, two operands with x.
std::vector<Operand> scalar_sources(const Alu& alu);

// ----------------------------------------------------------------------------
// Fetch

enum class FetchOpcode : uint8_t {
    VertexFetch = 0,
    TextureFetch = 1,
    GetTextureBorderColorFrac = 16,
    GetTextureComputedLod = 17,
    GetTextureGradients = 18,
    GetTextureWeights = 19,
    SetTextureLod = 24,
    SetTextureGradientsHorz = 25,
    SetTextureGradientsVert = 26,
};

enum class TextureDimension : uint8_t { D1 = 0, D2 = 1, D3 = 2, Cube = 3 };

// Destination swizzle of a fetch: 3 bits per component.
enum FetchSwizzle : uint8_t { kFetchX = 0, kFetchY, kFetchZ, kFetchW, kFetchZero, kFetchOne, kFetchKeep = 7 };

struct VertexFetch {
    uint32_t src_register, dst_register;
    bool src_relative, dst_relative;
    uint32_t const_index, const_select;  // fetch constant 3 * const_index + const_select
    uint32_t src_swizzle;                // 2 bits: which component holds the index
    uint32_t dst_swizzle;
    bool format_comp_all, num_format_all, signed_rf_mode_all, index_rounded;
    uint32_t format;
    int32_t exp_adjust;
    bool mini;
    bool predicated, predicate_condition;
    uint32_t stride;  // in words
    int32_t offset;   // in words
};

struct TextureFetch {
    FetchOpcode opcode;
    uint32_t src_register, dst_register;
    bool src_relative, dst_relative;
    bool fetch_valid_only;
    uint32_t const_index;
    bool unnormalized;
    uint32_t src_swizzle;  // 2 bits per component, absolute
    uint32_t dst_swizzle;
    uint32_t mag_filter, min_filter, mip_filter, aniso_filter, vol_mag_filter, vol_min_filter;
    bool use_computed_lod, use_register_lod, use_register_gradients;
    bool predicated, predicate_condition;
    bool sample_location_centered;
    int32_t lod_bias;  // in 1/16 steps
    TextureDimension dimension;
    int32_t offset_x, offset_y, offset_z;  // in half texels
};

bool is_vertex_fetch(const uint32_t* words);
VertexFetch decode_vertex_fetch(const uint32_t* words);
TextureFetch decode_texture_fetch(const uint32_t* words);

// ----------------------------------------------------------------------------
// Disassembly

std::string disassemble(const ControlFlow& cf);
std::string disassemble(const Alu& alu, bool pixel);
std::string disassemble(const VertexFetch& fetch);
std::string disassemble(const TextureFetch& fetch);

// A whole program, control flow and the instructions each exec runs.
std::string disassemble(const std::vector<uint32_t>& microcode, bool pixel);

}  // namespace ucode
