// ucode.cpp - see ucode.hpp.
#include "ucode.hpp"

#include <algorithm>
#include <cstdarg>
#include <cstdio>

namespace ucode {
namespace {

uint32_t bits(uint64_t value, int pos, int count) {
    return static_cast<uint32_t>((value >> pos) & ((uint64_t{1} << count) - 1));
}

int32_t signed_bits(uint64_t value, int pos, int count) {
    const uint32_t v = bits(value, pos, count);
    const uint32_t sign = 1u << (count - 1);
    return static_cast<int32_t>(v ^ sign) - static_cast<int32_t>(sign);
}

std::string format(const char* fmt, ...)
#if defined(__GNUC__) || defined(__clang__)
    __attribute__((format(printf, 1, 2)))
#endif
    ;

std::string format(const char* fmt, ...) {
    char buffer[256];
    va_list args;
    va_start(args, fmt);
    std::vsnprintf(buffer, sizeof(buffer), fmt, args);
    va_end(args);
    return buffer;
}

ControlFlow decode_cf(uint64_t v) {
    ControlFlow cf;
    cf.opcode = static_cast<CfOpcode>(bits(v, 44, 4));
    switch (cf.opcode) {
        case CfOpcode::Exec:
        case CfOpcode::ExecEnd:
        case CfOpcode::CondExec:
        case CfOpcode::CondExecEnd:
        case CfOpcode::CondExecPred:
        case CfOpcode::CondExecPredEnd:
        case CfOpcode::CondExecPredClean:
        case CfOpcode::CondExecPredCleanEnd:
            cf.address = bits(v, 0, 12);
            cf.count = bits(v, 12, 3);
            cf.sequence = bits(v, 16, 12);
            cf.bool_index = bits(v, 34, 8);
            cf.condition = bits(v, 42, 1) != 0;
            break;
        case CfOpcode::LoopStart:
            cf.address = bits(v, 0, 13);
            cf.loop_id = bits(v, 16, 5);
            break;
        case CfOpcode::LoopEnd:
            cf.address = bits(v, 0, 13);
            cf.loop_id = bits(v, 16, 5);
            cf.predicated_break = bits(v, 21, 1) != 0;
            cf.condition = bits(v, 42, 1) != 0;
            break;
        case CfOpcode::CondCall:
        case CfOpcode::CondJmp:
            cf.address = bits(v, 0, 13);
            cf.unconditional = bits(v, 13, 1) != 0;
            cf.predicated = bits(v, 14, 1) != 0;
            cf.bool_index = bits(v, 34, 8);
            cf.condition = bits(v, 42, 1) != 0;
            break;
        case CfOpcode::Alloc:
            cf.alloc_size = bits(v, 0, 3);
            cf.alloc_type = bits(v, 41, 2);
            break;
        default:
            break;
    }
    return cf;
}

const char kComponents[] = "xyzw";

std::string swizzle_text(const uint8_t s[4]) {
    std::string out(4, ' ');
    for (int i = 0; i < 4; ++i) out[i] = kComponents[s[i]];
    if (out == "xyzw") return "";
    return "." + out;
}

std::string mask_text(uint32_t mask) {
    if (mask == 0) return "._";
    std::string out = ".";
    for (int i = 0; i < 4; ++i)
        if (mask & (1u << i)) out += kComponents[i];
    return mask == 0xF ? "" : out;
}

std::string fetch_dst_swizzle(uint32_t s) {
    static const char kChars[] = "xyzw01?_";
    std::string out = ".";
    for (int i = 0; i < 4; ++i) out += kChars[(s >> (3 * i)) & 7];
    return out;
}

std::string operand_text(const Operand& o) {
    std::string reg = format("%c%u", o.temp ? 'r' : 'c', o.index);
    if (o.relative) reg += o.temp ? "[aL]" : (o.relative_a0 ? "[a0]" : "[aL]");
    if (o.abs) reg = "|" + reg + "|";
    return (o.negate ? "-" : "") + reg + swizzle_text(o.swizzle);
}

std::string export_name(uint32_t reg, bool pixel) {
    if (reg >= 32 && reg <= 37) return reg == 32 ? "eA" : format("eM%u", reg - 33);
    if (pixel) {
        if (reg < 4) return format("oC%u", reg);
        if (reg == 61) return "oDepth";
    } else {
        if (reg < 16) return format("o%u", reg);
        if (reg == 62) return "oPos";
        if (reg == 63) return "oPts";
    }
    return format("export%u", reg);
}

// How many constant operands come before source `src` among those the
// instruction reads.
int const_slot(const Alu& alu, int src) {
    const int vector_count = vector_operands(alu.vector_opcode);
    const ScalarForm form = scalar_form(alu.scalar_opcode);
    const bool scalar_reads_c = form == ScalarForm::One || form == ScalarForm::Two || form == ScalarForm::WithPrev;
    int slot = 0;
    for (int i = 0; i < src; ++i) {
        const bool used = i < vector_count || (i == 2 && scalar_reads_c);
        if (used && !alu.src_is_temp[i]) ++slot;
    }
    return slot;
}

Operand source(const Alu& alu, int src) {
    Operand o;
    const uint32_t reg = alu.src_register[src];
    o.temp = alu.src_is_temp[src];
    o.negate = alu.src_negate[src];
    if (o.temp) {
        o.index = reg & 0x3F;
        o.relative = (reg & 0x40) != 0;
        o.abs = (reg & 0x80) != 0;
    } else {
        o.index = reg;
        o.abs = alu.abs_constants;
        const int slot = const_slot(alu, src);
        o.relative = slot < 2 && alu.const_relative[slot];
        o.relative_a0 = alu.const_address_relative;
    }
    const uint32_t swizzle = alu.src_swizzle[src];
    for (int i = 0; i < 4; ++i) o.swizzle[i] = static_cast<uint8_t>(((swizzle >> (2 * i)) + i) & 3);
    return o;
}

const char* texture_opcode_name(const TextureFetch& t) {
    static const char* kFetch[] = {"tfetch1D", "tfetch2D", "tfetch3D", "tfetchCube"};
    switch (t.opcode) {
        case FetchOpcode::TextureFetch: return kFetch[static_cast<int>(t.dimension)];
        case FetchOpcode::GetTextureBorderColorFrac: return "getBCF";
        case FetchOpcode::GetTextureComputedLod: return "getCompTexLOD";
        case FetchOpcode::GetTextureGradients: return "getGradients";
        case FetchOpcode::GetTextureWeights: return "getWeights";
        case FetchOpcode::SetTextureLod: return "setTexLOD";
        case FetchOpcode::SetTextureGradientsHorz: return "setGradientH";
        case FetchOpcode::SetTextureGradientsVert: return "setGradientV";
        default: return "tfetch?";
    }
}

}  // namespace

// ----------------------------------------------------------------------------
// Control flow

bool ControlFlow::is_exec() const {
    switch (opcode) {
        case CfOpcode::Exec:
        case CfOpcode::ExecEnd:
        case CfOpcode::CondExec:
        case CfOpcode::CondExecEnd:
        case CfOpcode::CondExecPred:
        case CfOpcode::CondExecPredEnd:
        case CfOpcode::CondExecPredClean:
        case CfOpcode::CondExecPredCleanEnd: return true;
        default: return false;
    }
}

bool ControlFlow::ends_program() const {
    return opcode == CfOpcode::ExecEnd || opcode == CfOpcode::CondExecEnd || opcode == CfOpcode::CondExecPredEnd ||
           opcode == CfOpcode::CondExecPredCleanEnd;
}

bool ControlFlow::on_bool() const {
    return opcode == CfOpcode::CondExec || opcode == CfOpcode::CondExecEnd || opcode == CfOpcode::CondExecPredClean ||
           opcode == CfOpcode::CondExecPredCleanEnd;
}

bool ControlFlow::on_predicate() const {
    return opcode == CfOpcode::CondExecPred || opcode == CfOpcode::CondExecPredEnd;
}

bool read_control_flow(const std::vector<uint32_t>& microcode, std::vector<ControlFlow>& out, std::string& error) {
    out.clear();
    const size_t slots = microcode.size() / 3;
    size_t first_instruction = slots;
    for (size_t slot = 0; slot < slots && slot < first_instruction; ++slot) {
        const uint32_t* w = &microcode[slot * 3];
        const ControlFlow pair[2] = {decode_cf(w[0] | (uint64_t{w[1] & 0xFFFF} << 32)),
                                     decode_cf((w[1] >> 16) | (uint64_t{w[2]} << 16))};
        for (const ControlFlow& cf : pair) {
            if (cf.is_exec() && cf.count != 0) {
                if (cf.address + size_t{cf.count} > slots) {
                    error = "an exec runs past the end of the microcode";
                    return false;
                }
                first_instruction = std::min<size_t>(first_instruction, cf.address);
            }
            out.push_back(cf);
        }
    }
    if (out.empty()) {
        error = "the microcode is empty";
        return false;
    }
    return true;
}

// ----------------------------------------------------------------------------
// ALU

Alu decode_alu(const uint32_t* w) {
    Alu a;
    a.vector_dest = bits(w[0], 0, 6);
    a.vector_dest_relative = bits(w[0], 6, 1) != 0;
    a.abs_constants = bits(w[0], 7, 1) != 0;
    a.scalar_dest = bits(w[0], 8, 6);
    a.scalar_dest_relative = bits(w[0], 14, 1) != 0;
    a.export_data = bits(w[0], 15, 1) != 0;
    a.vector_write_mask = bits(w[0], 16, 4);
    a.scalar_write_mask = bits(w[0], 20, 4);
    a.vector_saturate = bits(w[0], 24, 1) != 0;
    a.scalar_saturate = bits(w[0], 25, 1) != 0;
    a.scalar_opcode = static_cast<ScalarOpcode>(bits(w[0], 26, 6));

    a.src_swizzle[2] = bits(w[1], 0, 8);
    a.src_swizzle[1] = bits(w[1], 8, 8);
    a.src_swizzle[0] = bits(w[1], 16, 8);
    a.src_negate[2] = bits(w[1], 24, 1) != 0;
    a.src_negate[1] = bits(w[1], 25, 1) != 0;
    a.src_negate[0] = bits(w[1], 26, 1) != 0;
    a.predicate_condition = bits(w[1], 27, 1) != 0;
    a.predicated = bits(w[1], 28, 1) != 0;
    a.const_address_relative = bits(w[1], 29, 1) != 0;
    a.const_relative[1] = bits(w[1], 30, 1) != 0;
    a.const_relative[0] = bits(w[1], 31, 1) != 0;

    a.src_register[2] = bits(w[2], 0, 8);
    a.src_register[1] = bits(w[2], 8, 8);
    a.src_register[0] = bits(w[2], 16, 8);
    a.vector_opcode = static_cast<VectorOpcode>(bits(w[2], 24, 5));
    a.src_is_temp[2] = bits(w[2], 29, 1) != 0;
    a.src_is_temp[1] = bits(w[2], 30, 1) != 0;
    a.src_is_temp[0] = bits(w[2], 31, 1) != 0;
    return a;
}

int vector_operands(VectorOpcode op) {
    switch (op) {
        case VectorOpcode::Frc:
        case VectorOpcode::Trunc:
        case VectorOpcode::Floor:
        case VectorOpcode::Max4: return 1;
        case VectorOpcode::Mad:
        case VectorOpcode::CndEq:
        case VectorOpcode::CndGe:
        case VectorOpcode::CndGt:
        case VectorOpcode::Dp2Add: return 3;
        default: return 2;
    }
}

ScalarForm scalar_form(ScalarOpcode op) {
    switch (op) {
        case ScalarOpcode::Adds:
        case ScalarOpcode::Muls:
        case ScalarOpcode::Maxs:
        case ScalarOpcode::Mins:
        case ScalarOpcode::MaxAs:
        case ScalarOpcode::MaxAsf:
        case ScalarOpcode::Subs:
        case ScalarOpcode::MulsPrev2: return ScalarForm::Two;
        case ScalarOpcode::AddsPrev:
        case ScalarOpcode::MulsPrev:
        case ScalarOpcode::SubsPrev: return ScalarForm::WithPrev;
        case ScalarOpcode::SetpClr:
        case ScalarOpcode::RetainPrev: return ScalarForm::None;
        case ScalarOpcode::Mulsc0:
        case ScalarOpcode::Mulsc1:
        case ScalarOpcode::Addsc0:
        case ScalarOpcode::Addsc1:
        case ScalarOpcode::Subsc0:
        case ScalarOpcode::Subsc1: return ScalarForm::ConstantTemp;
        default: return ScalarForm::One;
    }
}

const char* vector_name(VectorOpcode op) {
    static const char* kNames[] = {"add",   "mul",   "max",     "min",     "seq",     "sgt",     "sge",    "sne",
                                   "frc",   "trunc", "floor",   "mad",     "cndeq",   "cndge",   "cndgt",  "dp4",
                                   "dp3",   "dp2add", "cube",   "max4",    "setp_eq_push", "setp_ne_push",
                                   "setp_gt_push", "setp_ge_push", "kill_eq", "kill_gt", "kill_ge", "kill_ne",
                                   "dst",   "maxa"};
    const auto i = static_cast<size_t>(op);
    return i < sizeof(kNames) / sizeof(kNames[0]) ? kNames[i] : "vector?";
}

const char* scalar_name(ScalarOpcode op) {
    static const char* kNames[] = {
        "adds",    "adds_prev", "muls",     "muls_prev", "muls_prev2", "maxs",     "mins",     "seqs",
        "sgts",    "sges",      "snes",     "frcs",      "truncs",     "floors",   "exp",      "logc",
        "log",     "rcpc",      "rcpf",     "rcp",       "rsqc",       "rsqf",     "rsq",      "maxas",
        "maxasf",  "subs",      "subs_prev", "setp_eq",  "setp_ne",    "setp_gt",  "setp_ge",  "setp_inv",
        "setp_pop", "setp_clr", "setp_rstr", "kills_eq", "kills_gt",   "kills_ge", "kills_ne", "kills_one",
        "sqrt",    nullptr,     "mulsc",    "mulsc",     "addsc",      "addsc",    "subsc",    "subsc",
        "sin",     "cos",       "retain_prev"};
    const auto i = static_cast<size_t>(op);
    return i < sizeof(kNames) / sizeof(kNames[0]) ? kNames[i] : nullptr;
}

std::vector<Operand> vector_sources(const Alu& alu) {
    std::vector<Operand> out;
    for (int i = 0; i < vector_operands(alu.vector_opcode); ++i) out.push_back(source(alu, i));
    return out;
}

std::vector<Operand> scalar_sources(const Alu& alu) {
    std::vector<Operand> out;
    const uint32_t swizzle = alu.src_swizzle[2];
    const auto a = static_cast<uint8_t>(((swizzle >> 6) + 3) & 3);
    const auto b = static_cast<uint8_t>(swizzle & 3);
    switch (scalar_form(alu.scalar_opcode)) {
        case ScalarForm::None: break;
        case ScalarForm::One:
        case ScalarForm::Two:
        case ScalarForm::WithPrev: {
            Operand o = source(alu, 2);
            o.swizzle[0] = a;
            o.swizzle[1] = b;
            o.swizzle[2] = o.swizzle[3] = a;
            out.push_back(o);
            break;
        }
        case ScalarForm::ConstantTemp: {
            Operand c;
            c.temp = false;
            c.index = alu.src_register[2];
            c.abs = alu.abs_constants;
            c.negate = alu.src_negate[2];
            const int slot = const_slot(alu, 2);
            c.relative = slot < 2 && alu.const_relative[slot];
            c.relative_a0 = alu.const_address_relative;
            c.swizzle[0] = c.swizzle[1] = c.swizzle[2] = c.swizzle[3] = a;
            Operand t;
            t.temp = true;
            t.index = (static_cast<uint32_t>(alu.scalar_opcode) & 1) | (alu.src_is_temp[2] ? 2u : 0u) |
                      (swizzle & 0x3C);
            t.abs = alu.abs_constants;
            t.negate = alu.src_negate[2];
            t.swizzle[0] = t.swizzle[1] = t.swizzle[2] = t.swizzle[3] = b;
            out.push_back(c);
            out.push_back(t);
            break;
        }
    }
    return out;
}

// ----------------------------------------------------------------------------
// Fetch

bool is_vertex_fetch(const uint32_t* words) { return bits(words[0], 0, 5) == 0; }

VertexFetch decode_vertex_fetch(const uint32_t* w) {
    VertexFetch f;
    f.src_register = bits(w[0], 5, 6);
    f.src_relative = bits(w[0], 11, 1) != 0;
    f.dst_register = bits(w[0], 12, 6);
    f.dst_relative = bits(w[0], 18, 1) != 0;
    f.const_index = bits(w[0], 20, 5);
    f.const_select = bits(w[0], 25, 2);
    f.src_swizzle = bits(w[0], 30, 2);
    f.dst_swizzle = bits(w[1], 0, 12);
    f.format_comp_all = bits(w[1], 12, 1) != 0;
    f.num_format_all = bits(w[1], 13, 1) != 0;
    f.signed_rf_mode_all = bits(w[1], 14, 1) != 0;
    f.index_rounded = bits(w[1], 15, 1) != 0;
    f.format = bits(w[1], 16, 6);
    f.exp_adjust = signed_bits(w[1], 24, 6);
    f.mini = bits(w[1], 30, 1) != 0;
    f.predicated = bits(w[1], 31, 1) != 0;
    f.stride = bits(w[2], 0, 8);
    f.offset = signed_bits(w[2], 8, 23);
    f.predicate_condition = bits(w[2], 31, 1) != 0;
    return f;
}

TextureFetch decode_texture_fetch(const uint32_t* w) {
    TextureFetch t;
    t.opcode = static_cast<FetchOpcode>(bits(w[0], 0, 5));
    t.src_register = bits(w[0], 5, 6);
    t.src_relative = bits(w[0], 11, 1) != 0;
    t.dst_register = bits(w[0], 12, 6);
    t.dst_relative = bits(w[0], 18, 1) != 0;
    t.fetch_valid_only = bits(w[0], 19, 1) != 0;
    t.const_index = bits(w[0], 20, 5);
    t.unnormalized = bits(w[0], 25, 1) != 0;
    t.src_swizzle = bits(w[0], 26, 6);
    t.dst_swizzle = bits(w[1], 0, 12);
    t.mag_filter = bits(w[1], 12, 2);
    t.min_filter = bits(w[1], 14, 2);
    t.mip_filter = bits(w[1], 16, 2);
    t.aniso_filter = bits(w[1], 18, 3);
    t.vol_mag_filter = bits(w[1], 24, 2);
    t.vol_min_filter = bits(w[1], 26, 2);
    t.use_computed_lod = bits(w[1], 28, 1) != 0;
    t.use_register_lod = bits(w[1], 29, 1) != 0;
    t.predicated = bits(w[1], 31, 1) != 0;
    t.use_register_gradients = bits(w[2], 0, 1) != 0;
    t.sample_location_centered = bits(w[2], 1, 1) != 0;
    t.lod_bias = signed_bits(w[2], 2, 7);
    t.dimension = static_cast<TextureDimension>(bits(w[2], 14, 2));
    t.offset_x = signed_bits(w[2], 16, 5);
    t.offset_y = signed_bits(w[2], 21, 5);
    t.offset_z = signed_bits(w[2], 26, 5);
    t.predicate_condition = bits(w[2], 31, 1) != 0;
    return t;
}

// ----------------------------------------------------------------------------
// Disassembly

std::string disassemble(const ControlFlow& cf) {
    static const char* kNames[] = {"nop",       "exec",          "exec_end",      "cexec",       "cexec_end",
                                   "pexec",     "pexec_end",     "loop",          "endloop",     "ccall",
                                   "ret",       "cjmp",          "alloc",         "cexec_pclean", "cexec_pclean_end",
                                   "mark_vs_fetch_done"};
    std::string out = kNames[static_cast<int>(cf.opcode)];
    if (cf.is_exec()) {
        if (cf.on_bool()) out += format(" %sb%u", cf.condition ? "" : "!", cf.bool_index);
        if (cf.on_predicate()) out += cf.condition ? " p0" : " !p0";
        out += format(" addr=%u count=%u seq=", cf.address, cf.count);
        for (uint32_t i = 0; i < cf.count; ++i) {
            const uint32_t s = (cf.sequence >> (2 * i)) & 3;
            out += (s & 1) ? 'F' : 'A';
            if (s & 2) out += 's';
        }
        return out;
    }
    switch (cf.opcode) {
        case CfOpcode::LoopStart: return out + format(" i%u, end=%u", cf.loop_id, cf.address);
        case CfOpcode::LoopEnd:
            return out + format(" i%u, start=%u%s", cf.loop_id, cf.address,
                                cf.predicated_break ? (cf.condition ? " break_if p0" : " break_if !p0") : "");
        case CfOpcode::CondCall:
        case CfOpcode::CondJmp:
            if (cf.unconditional) return out + format(" %u", cf.address);
            if (cf.predicated) return out + format(" %sp0, %u", cf.condition ? "" : "!", cf.address);
            return out + format(" %sb%u, %u", cf.condition ? "" : "!", cf.bool_index, cf.address);
        case CfOpcode::Alloc: {
            static const char* kTypes[] = {"none", "position", "interpolators/colours", "memory"};
            return out + format(" %s size=%u", kTypes[cf.alloc_type], cf.alloc_size);
        }
        default: return out;
    }
}

std::string disassemble(const Alu& alu, bool pixel) {
    std::string out;
    if (alu.predicated) out += alu.predicate_condition ? "(p0) " : "(!p0) ";

    auto dest = [&](uint32_t reg, bool relative, uint32_t mask) {
        std::string d = alu.export_data ? export_name(reg, pixel) : format("r%u", reg);
        if (relative && !alu.export_data) d += "[aL]";
        return d + mask_text(mask);
    };

    out += vector_name(alu.vector_opcode);
    if (alu.vector_saturate) out += "_sat";
    out += " " + dest(alu.vector_dest, alu.vector_dest_relative, alu.vector_write_mask);
    for (const Operand& o : vector_sources(alu)) out += ", " + operand_text(o);

    // A scalar half that keeps the previous result and writes nothing does nothing.
    if (alu.scalar_opcode == ScalarOpcode::RetainPrev && alu.scalar_write_mask == 0) return out;
    const char* scalar = scalar_name(alu.scalar_opcode);
    out += " | ";
    out += scalar ? scalar : "scalar?";
    if (alu.scalar_saturate) out += "_sat";
    const uint32_t scalar_reg = alu.export_data ? alu.vector_dest : alu.scalar_dest;
    out += " " + dest(scalar_reg, alu.scalar_dest_relative, alu.scalar_write_mask);
    const ScalarForm form = scalar_form(alu.scalar_opcode);
    const std::vector<Operand> sources = scalar_sources(alu);
    for (size_t i = 0; i < sources.size(); ++i) {
        Operand o = sources[i];
        std::string text = operand_text(o);
        // Show only the components read: a (and b).
        const size_t dot = text.rfind('.');
        const std::string base = dot == std::string::npos ? text : text.substr(0, dot);
        std::string comps(1, kComponents[o.swizzle[0]]);
        if (form == ScalarForm::Two) comps += kComponents[o.swizzle[1]];
        out += ", " + base + "." + comps;
    }
    if (form == ScalarForm::WithPrev || alu.scalar_opcode == ScalarOpcode::MulsPrev2) out += ", ps";
    if (alu.export_data && alu.scalar_dest_relative) out += " (zero rest)";
    return out;
}

std::string disassemble(const VertexFetch& f) {
    std::string out;
    if (f.predicated) out += f.predicate_condition ? "(p0) " : "(!p0) ";
    out += f.mini ? "vfetch_mini" : "vfetch";
    out += format(" r%u%s%s, r%u%s.%c, vf%u", f.dst_register, f.dst_relative ? "[aL]" : "",
                  fetch_dst_swizzle(f.dst_swizzle).c_str(), f.src_register, f.src_relative ? "[aL]" : "",
                  kComponents[f.src_swizzle], f.const_index * 3 + f.const_select);
    out += format(" format=%u stride=%u offset=%d", f.format, f.stride, f.offset);
    if (f.signed_rf_mode_all) out += " signed";
    if (!f.num_format_all) out += " normalized";
    if (f.format_comp_all) out += " comp_all";
    if (f.exp_adjust) out += format(" exp_adjust=%d", f.exp_adjust);
    return out;
}

std::string disassemble(const TextureFetch& t) {
    std::string out;
    if (t.predicated) out += t.predicate_condition ? "(p0) " : "(!p0) ";
    out += texture_opcode_name(t);
    std::string src(3, ' ');
    for (int i = 0; i < 3; ++i) src[i] = kComponents[(t.src_swizzle >> (2 * i)) & 3];
    out += format(" r%u%s%s, r%u%s.%s, tf%u", t.dst_register, t.dst_relative ? "[aL]" : "",
                  fetch_dst_swizzle(t.dst_swizzle).c_str(), t.src_register, t.src_relative ? "[aL]" : "",
                  src.c_str(), t.const_index);
    if (t.unnormalized) out += " unnormalized";
    if (t.offset_x || t.offset_y || t.offset_z)
        out += format(" offset=(%g,%g,%g)", t.offset_x / 2.0, t.offset_y / 2.0, t.offset_z / 2.0);
    if (t.lod_bias) out += format(" lod_bias=%g", t.lod_bias / 16.0);
    if (t.use_register_lod) out += " register_lod";
    if (!t.use_computed_lod) out += " no_computed_lod";
    if (t.use_register_gradients) out += " register_gradients";
    if (t.fetch_valid_only) out += " valid_only";
    static const char* kFilters[] = {"point", "linear", "basemap", "fetch"};
    if (t.mag_filter != 3) out += std::string(" mag=") + kFilters[t.mag_filter];
    if (t.min_filter != 3) out += std::string(" min=") + kFilters[t.min_filter];
    if (t.mip_filter != 3) out += std::string(" mip=") + kFilters[t.mip_filter];
    if (t.aniso_filter != 7) out += format(" aniso=%u", t.aniso_filter);
    return out;
}

std::string disassemble(const std::vector<uint32_t>& microcode, bool pixel) {
    std::vector<ControlFlow> program;
    std::string error;
    if (!read_control_flow(microcode, program, error)) return "; " + error + "\n";
    std::string out;
    for (size_t i = 0; i < program.size(); ++i) {
        const ControlFlow& cf = program[i];
        out += format("%3zu  ", i) + disassemble(cf) + "\n";
        if (!cf.is_exec()) continue;
        for (uint32_t n = 0; n < cf.count; ++n) {
            const uint32_t slot = cf.address + n;
            const uint32_t* w = &microcode[slot * 3];
            std::string text;
            if ((cf.sequence >> (2 * n)) & 1)
                text = is_vertex_fetch(w) ? disassemble(decode_vertex_fetch(w)) : disassemble(decode_texture_fetch(w));
            else
                text = disassemble(decode_alu(w), pixel);
            out += format("       %3u  ", slot) + text + "\n";
        }
    }
    return out;
}

}  // namespace ucode
