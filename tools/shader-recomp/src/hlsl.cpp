// hlsl.cpp - see hlsl.hpp.
//
// Instruction semantics follow Xenia's documentation of the Xenos ISA
// (src/xenia/gpu/ucode.h). The vector and scalar halves of an ALU
// instruction read their sources before either writes, so each instruction
// becomes a block that computes both results into locals first.
#include "hlsl.hpp"

#include "ucode.hpp"

#include <cmath>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <map>
#include <set>

namespace hlsl {
namespace {

using ucode::Alu;
using ucode::CfOpcode;
using ucode::ControlFlow;
using ucode::Operand;
using ucode::ScalarForm;
using ucode::ScalarOpcode;
using ucode::TextureFetch;
using ucode::VectorOpcode;
using ucode::VertexFetch;
using xenos::Usage;

struct Unsupported {
    std::string what;
};

[[noreturn]] void unsupported(const std::string& what) { throw Unsupported{what}; }

std::string format(const char* fmt, ...)
#if defined(__GNUC__) || defined(__clang__)
    __attribute__((format(printf, 1, 2)))
#endif
    ;

std::string format(const char* fmt, ...) {
    char buffer[512];
    va_list args;
    va_start(args, fmt);
    std::vsnprintf(buffer, sizeof(buffer), fmt, args);
    va_end(args);
    return buffer;
}

const char kComponents[] = "xyzw";

// Vertex input locations, by semantic: every input Saints Row's vertex
// shaders declare, within Vulkan's guaranteed 16 attributes.
struct InputLocation {
    Usage usage;
    uint32_t index;
    uint32_t location;
};
constexpr InputLocation kInputLocations[] = {
    {Usage::Position, 0, 0},  {Usage::Normal, 0, 1},       {Usage::TexCoord, 0, 2},    {Usage::Tangent, 0, 3},
    {Usage::TexCoord, 1, 4},  {Usage::Position, 1, 5},     {Usage::BlendWeight, 0, 6}, {Usage::BlendIndices, 0, 7},
    {Usage::Normal, 1, 8},    {Usage::TexCoord, 2, 9},     {Usage::Color, 0, 10},      {Usage::Tangent, 1, 11},
    {Usage::TexCoord, 3, 12},
};

uint32_t input_location(Usage usage, uint32_t index) {
    for (const InputLocation& l : kInputLocations)
        if (l.usage == usage && l.index == index) return l.location;
    unsupported(format("vertex input %s%u has no location assigned", xenos::semantic(usage), index));
}

// Interpolators: TEXCOORD0-15 at 0-15, COLOR0-1 at 16-17.
uint32_t interpolator_location(Usage usage, uint32_t index) {
    if (usage == Usage::TexCoord && index < 16) return index;
    if (usage == Usage::Color && index < 2) return 16 + index;
    unsupported(format("interpolator %s%u has no location assigned", xenos::semantic(usage), index));
}

std::string semantic_name(Usage usage, uint32_t index) { return format("%s%u", xenos::semantic(usage), index); }

// A float literal that reads back as exactly `bits`.
std::string float_literal(uint32_t bits) {
    float f;
    std::memcpy(&f, &bits, sizeof(f));
    if (!std::isfinite(f)) unsupported("a literal constant is not finite");
    if (bits == 0x80000000) return "-0.0";
    char buffer[32];
    std::snprintf(buffer, sizeof(buffer), "%.9g", f);
    std::string s = buffer;
    if (s.find_first_of(".e") == std::string::npos) s += ".0";
    return s;
}

std::string mask_text(uint32_t mask) {
    std::string out;
    for (int i = 0; i < 4; ++i)
        if (mask & (1u << i)) out += kComponents[i];
    return out;
}

class Writer {
public:
    explicit Writer(const xenos::Program& p) : p_(p) {}

    std::string run(const std::string& comment) {
        std::vector<ControlFlow> cf;
        std::string error;
        if (!ucode::read_control_flow(p_.microcode, cf, error)) unsupported(error);
        body(cf);
        return assemble(comment);
    }

private:
    // ------------------------------------------------------------------
    // Output helpers

    void line(const std::string& text) {
        out_.append(indent_ * 4, ' ');
        out_ += text;
        out_ += '\n';
    }
    void open(const std::string& text) {
        if (!text.empty()) line(text);
        line("{");
        ++indent_;
    }
    void close() {
        --indent_;
        line("}");
    }

    std::string reg(uint32_t index) {
        if (index >= 64) unsupported("a register past r63");
        max_register_ = std::max(max_register_, index);
        return format("r%u", index);
    }

    // ------------------------------------------------------------------
    // Control flow

    void body(const std::vector<ControlFlow>& program) {
        // Without jumps the program runs in order; a conditional end leaves
        // through the do/while around the body.
        for (const ControlFlow& cf : program) {
            switch (cf.opcode) {
                case CfOpcode::Nop:
                case CfOpcode::Alloc:
                case CfOpcode::MarkVsFetchDone: continue;
                case CfOpcode::LoopStart:
                case CfOpcode::LoopEnd:
                case CfOpcode::CondCall:
                case CfOpcode::Return:
                case CfOpcode::CondJmp: unsupported(std::string("control flow: ") + ucode::disassemble(cf));
                default: break;
            }
            line("// " + ucode::disassemble(cf));
            const bool conditional = cf.on_bool() || cf.on_predicate();
            if (cf.on_bool()) open(format("if (%sXE_BOOL(%u))", cf.condition ? "" : "!", cf.bool_index));
            if (cf.on_predicate()) open(cf.condition ? "if (p0)" : "if (!p0)");
            for (uint32_t i = 0; i < cf.count; ++i) {
                const uint32_t slot = cf.address + i;
                const uint32_t* w = &p_.microcode[slot * 3];
                if ((cf.sequence >> (2 * i)) & 1) {
                    if (ucode::is_vertex_fetch(w)) vertex_fetch(ucode::decode_vertex_fetch(w), slot);
                    else texture_fetch(ucode::decode_texture_fetch(w));
                } else {
                    alu(ucode::decode_alu(w));
                }
            }
            if (cf.ends_program()) {
                if (!conditional) return;  // nothing after it runs
                line("break;");
            }
            if (conditional) close();
        }
        unsupported("the program does not end");
    }

    // ------------------------------------------------------------------
    // Operands

    std::string constant(const Operand& o) {
        if (o.relative) {
            if (!o.relative_a0) unsupported("a constant relative to the loop counter");
            uses_relative_constants_ = true;
            if (!p_.literals.empty()) uses_relative_with_literals_ = true;
            return format("xe_c_relative_lit(%u + a0)", o.index);
        }
        if (p_.literals.count(o.index)) {
            literals_used_.insert(o.index);
            return format("xe_l%u", o.index);
        }
        return format("XE_C(%u)", o.index);
    }

    // A source operand as a float4 expression, swizzled.
    std::string operand(const Operand& o) {
        std::string base;
        if (o.temp) {
            if (o.relative) unsupported("a temporary register relative to the loop counter");
            base = reg(o.index);
        } else {
            base = constant(o);
        }
        if (o.abs) base = "abs(" + base + ")";
        std::string swizzle;
        for (int i = 0; i < 4; ++i) swizzle += kComponents[o.swizzle[i]];
        const std::string out = swizzle == "xyzw" ? base : base + "." + swizzle;
        return o.negate ? "-" + out : out;
    }

    // One component of an operand, as a float expression.
    std::string component(const Operand& o, int which) {
        Operand single = o;
        for (int i = 0; i < 4; ++i) single.swizzle[i] = o.swizzle[which];
        std::string s = operand(single);
        // operand() gave a .cccc swizzle; keep one component.
        return s.substr(0, s.size() - 3);
    }

    // ------------------------------------------------------------------
    // ALU

    struct VectorResult {
        std::string value;      // float4
        std::string predicate;  // new p0, if set
        std::string a0;         // new a0, if set
        std::string kill;       // kill condition, if any
    };

    VectorResult vector_op(const Alu& alu) {
        const std::vector<Operand> s = ucode::vector_sources(alu);
        auto src = [&](size_t i) { return operand(s[i]); };
        VectorResult r;
        auto compare = [&](const char* op) { return format("float4(%s %s %s)", src(0).c_str(), op, src(1).c_str()); };
        auto setp_push = [&](const char* op) {
            const std::string a = component(s[0], 3), b = component(s[1], 3);
            r.predicate = format("(%s == 0.0 && %s %s 0.0)", a.c_str(), b.c_str(), op);
            r.value = format("(%s ? float4(0, 0, 0, 0) : (%s + 1.0).xxxx)", r.predicate.c_str(),
                             component(s[0], 0).c_str());
        };
        auto kill = [&](const char* op) {
            r.kill = format("any(%s %s %s)", src(0).c_str(), op, src(1).c_str());
            r.value = format("(%s ? float4(1, 1, 1, 1) : float4(0, 0, 0, 0))", r.kill.c_str());
        };
        switch (alu.vector_opcode) {
            case VectorOpcode::Add: r.value = src(0) + " + " + src(1); break;
            case VectorOpcode::Mul: r.value = src(0) + " * " + src(1); break;
            case VectorOpcode::Max: r.value = "max(" + src(0) + ", " + src(1) + ")"; break;
            case VectorOpcode::Min: r.value = "min(" + src(0) + ", " + src(1) + ")"; break;
            case VectorOpcode::Seq: r.value = compare("=="); break;
            case VectorOpcode::Sgt: r.value = compare(">"); break;
            case VectorOpcode::Sge: r.value = compare(">="); break;
            case VectorOpcode::Sne: r.value = compare("!="); break;
            case VectorOpcode::Frc: r.value = "frac(" + src(0) + ")"; break;
            case VectorOpcode::Trunc: r.value = "trunc(" + src(0) + ")"; break;
            case VectorOpcode::Floor: r.value = "floor(" + src(0) + ")"; break;
            case VectorOpcode::Mad: r.value = src(0) + " * " + src(1) + " + " + src(2); break;
            case VectorOpcode::CndEq: r.value = "select(" + src(0) + " == 0.0, " + src(1) + ", " + src(2) + ")"; break;
            case VectorOpcode::CndGe: r.value = "select(" + src(0) + " >= 0.0, " + src(1) + ", " + src(2) + ")"; break;
            case VectorOpcode::CndGt: r.value = "select(" + src(0) + " > 0.0, " + src(1) + ", " + src(2) + ")"; break;
            case VectorOpcode::Dp4: r.value = "dot(" + src(0) + ", " + src(1) + ").xxxx"; break;
            case VectorOpcode::Dp3:
                r.value = "dot((" + src(0) + ").xyz, (" + src(1) + ").xyz).xxxx";
                break;
            case VectorOpcode::Dp2Add:
                r.value = "(dot((" + src(0) + ").xy, (" + src(1) + ").xy) + " + component(s[2], 0) + ").xxxx";
                break;
            case VectorOpcode::Cube: r.value = "xe_cube(" + src(0) + ", " + src(1) + ")"; break;
            case VectorOpcode::Max4: {
                const std::string a = src(0);
                r.value = "max(max((" + a + ").x, (" + a + ").y), max((" + a + ").z, (" + a + ").w)).xxxx";
                break;
            }
            case VectorOpcode::SetpEqPush: setp_push("=="); break;
            case VectorOpcode::SetpNePush: setp_push("!="); break;
            case VectorOpcode::SetpGtPush: setp_push(">"); break;
            case VectorOpcode::SetpGePush: setp_push(">="); break;
            case VectorOpcode::KillEq: kill("=="); break;
            case VectorOpcode::KillGt: kill(">"); break;
            case VectorOpcode::KillGe: kill(">="); break;
            case VectorOpcode::KillNe: kill("!="); break;
            case VectorOpcode::Dst: {
                const std::string a = src(0), b = src(1);
                r.value = "float4(1.0, (" + a + ").y * (" + b + ").y, (" + a + ").z, (" + b + ").w)";
                break;
            }
            case VectorOpcode::MaxA:
                r.a0 = "(int)clamp(floor(" + component(s[0], 3) + " + 0.5), -256.0, 255.0)";
                r.value = "max(" + src(0) + ", " + src(1) + ")";
                break;
            default: unsupported(format("vector opcode %u", static_cast<unsigned>(alu.vector_opcode)));
        }
        return r;
    }

    struct ScalarResult {
        std::string value;  // float
        std::string predicate;
        std::string a0;
        std::string kill;
    };

    ScalarResult scalar_op(const Alu& alu) {
        const std::vector<Operand> s = ucode::scalar_sources(alu);
        ScalarResult r;
        const ScalarForm form = ucode::scalar_form(alu.scalar_opcode);
        std::string a, b;
        if (form == ScalarForm::One || form == ScalarForm::Two || form == ScalarForm::WithPrev) {
            a = component(s[0], 0);
            b = component(s[0], 1);
        } else if (form == ScalarForm::ConstantTemp) {
            a = component(s[0], 0);
            b = component(s[1], 0);
        }
        auto setp = [&](const std::string& condition, const std::string& value) {
            r.predicate = condition;
            r.value = value;
        };
        auto kill = [&](const std::string& condition) {
            r.kill = condition;
            r.value = "(" + condition + " ? 1.0 : 0.0)";
        };
        switch (alu.scalar_opcode) {
            case ScalarOpcode::Adds: r.value = a + " + " + b; break;
            case ScalarOpcode::AddsPrev: r.value = a + " + ps"; break;
            case ScalarOpcode::Muls: r.value = a + " * " + b; break;
            case ScalarOpcode::MulsPrev: r.value = a + " * ps"; break;
            case ScalarOpcode::MulsPrev2: r.value = "xe_muls_prev2(" + a + ", " + b + ", ps)"; break;
            case ScalarOpcode::Maxs: r.value = "max(" + a + ", " + b + ")"; break;
            case ScalarOpcode::Mins: r.value = "min(" + a + ", " + b + ")"; break;
            case ScalarOpcode::Seqs: r.value = "(" + a + " == 0.0 ? 1.0 : 0.0)"; break;
            case ScalarOpcode::Sgts: r.value = "(" + a + " > 0.0 ? 1.0 : 0.0)"; break;
            case ScalarOpcode::Sges: r.value = "(" + a + " >= 0.0 ? 1.0 : 0.0)"; break;
            case ScalarOpcode::Snes: r.value = "(" + a + " != 0.0 ? 1.0 : 0.0)"; break;
            case ScalarOpcode::Frcs: r.value = "frac(" + a + ")"; break;
            case ScalarOpcode::Truncs: r.value = "trunc(" + a + ")"; break;
            case ScalarOpcode::Floors: r.value = "floor(" + a + ")"; break;
            case ScalarOpcode::Exp: r.value = "exp2(" + a + ")"; break;
            case ScalarOpcode::Logc: r.value = "xe_log_clamped(" + a + ")"; break;
            case ScalarOpcode::Log: r.value = "log2(" + a + ")"; break;
            case ScalarOpcode::Rcpc: r.value = "xe_rcp_clamped(" + a + ")"; break;
            case ScalarOpcode::Rcpf: r.value = "xe_rcp_flushed(" + a + ")"; break;
            case ScalarOpcode::Rcp: r.value = "rcp(" + a + ")"; break;
            case ScalarOpcode::Rsqc: r.value = "xe_rsq_clamped(" + a + ")"; break;
            case ScalarOpcode::Rsqf: r.value = "xe_rsq_flushed(" + a + ")"; break;
            case ScalarOpcode::Rsq: r.value = "rsqrt(" + a + ")"; break;
            case ScalarOpcode::MaxAs:
                r.a0 = "(int)clamp(floor(" + a + " + 0.5), -256.0, 255.0)";
                r.value = "max(" + a + ", " + b + ")";
                break;
            case ScalarOpcode::MaxAsf:
                r.a0 = "(int)clamp(floor(" + a + "), -256.0, 255.0)";
                r.value = "max(" + a + ", " + b + ")";
                break;
            case ScalarOpcode::Subs: r.value = a + " - " + b; break;
            case ScalarOpcode::SubsPrev: r.value = a + " - ps"; break;
            case ScalarOpcode::SetpEq: setp("(" + a + " == 0.0)", "(" + a + " == 0.0 ? 0.0 : 1.0)"); break;
            case ScalarOpcode::SetpNe: setp("(" + a + " != 0.0)", "(" + a + " != 0.0 ? 0.0 : 1.0)"); break;
            case ScalarOpcode::SetpGt: setp("(" + a + " > 0.0)", "(" + a + " > 0.0 ? 0.0 : 1.0)"); break;
            case ScalarOpcode::SetpGe: setp("(" + a + " >= 0.0)", "(" + a + " >= 0.0 ? 0.0 : 1.0)"); break;
            case ScalarOpcode::SetpInv:
                setp("(" + a + " == 1.0)", "(" + a + " == 1.0 ? 0.0 : (" + a + " == 0.0 ? 1.0 : " + a + "))");
                break;
            case ScalarOpcode::SetpPop:
                setp("(" + a + " - 1.0 <= 0.0)", "(" + a + " - 1.0 <= 0.0 ? 0.0 : " + a + " - 1.0)");
                break;
            case ScalarOpcode::SetpClr: setp("false", "XE_FLT_MAX"); break;
            case ScalarOpcode::SetpRstr: setp("(" + a + " == 0.0)", a); break;
            case ScalarOpcode::KillsEq: kill("(" + a + " == 0.0)"); break;
            case ScalarOpcode::KillsGt: kill("(" + a + " > 0.0)"); break;
            case ScalarOpcode::KillsGe: kill("(" + a + " >= 0.0)"); break;
            case ScalarOpcode::KillsNe: kill("(" + a + " != 0.0)"); break;
            case ScalarOpcode::KillsOne: kill("(" + a + " == 1.0)"); break;
            case ScalarOpcode::Sqrt: r.value = "sqrt(" + a + ")"; break;
            case ScalarOpcode::Mulsc0:
            case ScalarOpcode::Mulsc1: r.value = a + " * " + b; break;
            case ScalarOpcode::Addsc0:
            case ScalarOpcode::Addsc1: r.value = a + " + " + b; break;
            case ScalarOpcode::Subsc0:
            case ScalarOpcode::Subsc1: r.value = a + " - " + b; break;
            case ScalarOpcode::Sin: r.value = "sin(" + a + ")"; break;
            case ScalarOpcode::Cos: r.value = "cos(" + a + ")"; break;
            case ScalarOpcode::RetainPrev: r.value = "ps"; break;
            default: unsupported(format("scalar opcode %u", static_cast<unsigned>(alu.scalar_opcode)));
        }
        return r;
    }

    // The local an export register is written to.
    std::string export_target(uint32_t reg) {
        if (p_.pixel) {
            if (reg == 0) return "oC0";
            if (reg < 4) unsupported(format("pixel shader export to colour %u", reg));
            if (reg == 61) unsupported("pixel shader depth export");
        } else {
            if (reg < 16) {
                exports_.insert(reg);
                return format("o%u", reg);
            }
            if (reg == 62) return "oPos";
            if (reg == 63) {
                exports_point_size_ = true;
                return "oPts";
            }
        }
        unsupported(format("export to register %u (memory export?)", reg));
    }

    void alu(const Alu& alu) {
        line("// " + ucode::disassemble(alu, p_.pixel));
        if (alu.vector_dest_relative && !alu.export_data) unsupported("a vector destination relative to aL");
        if (alu.scalar_dest_relative && !alu.export_data) unsupported("a scalar destination relative to aL");
        if (alu.predicated) open(alu.predicate_condition ? "if (p0)" : "if (!p0)");
        else open("");

        const VectorResult v = vector_op(alu);
        if (!ucode::scalar_name(alu.scalar_opcode)) unsupported("an invalid scalar opcode");
        const ScalarResult s = scalar_op(alu);
        if (!v.predicate.empty() && !s.predicate.empty()) unsupported("both halves set the predicate");
        if (!v.a0.empty() && !s.a0.empty()) unsupported("both halves set a0");

        line("float4 v = " + v.value + ";");
        line("float s = " + s.value + ";");
        if (alu.vector_saturate) line("v = saturate(v);");
        if (alu.scalar_saturate) line("s = saturate(s);");

        const std::string kill = !v.kill.empty() ? v.kill : s.kill;
        if (!kill.empty()) {
            if (!p_.pixel) unsupported("kill in a vertex shader");
            line("if (" + kill + ") discard;");
        }

        if (alu.export_data) {
            const std::string target = export_target(alu.vector_dest);
            const uint32_t vector_mask = alu.vector_write_mask & ~alu.scalar_write_mask;
            const uint32_t scalar_mask = alu.scalar_write_mask & ~alu.vector_write_mask;
            const uint32_t one_mask = alu.vector_write_mask & alu.scalar_write_mask;
            const uint32_t zero_mask =
                alu.scalar_dest_relative ? 0xF & ~(alu.vector_write_mask | alu.scalar_write_mask) : 0;
            if (vector_mask) line(target + "." + mask_text(vector_mask) + " = v." + mask_text(vector_mask) + ";");
            if (scalar_mask) line(target + "." + mask_text(scalar_mask) + " = s;");
            if (one_mask) line(target + "." + mask_text(one_mask) + " = 1.0;");
            if (zero_mask) line(target + "." + mask_text(zero_mask) + " = 0.0;");
        } else {
            if (alu.vector_write_mask) {
                const std::string m = mask_text(alu.vector_write_mask);
                line(reg(alu.vector_dest) + "." + m + " = v." + m + ";");
                note_write(alu.vector_dest, alu.vector_write_mask);
            }
            if (alu.scalar_write_mask) {
                line(reg(alu.scalar_dest) + "." + mask_text(alu.scalar_write_mask) + " = s;");
                note_write(alu.scalar_dest, alu.scalar_write_mask);
            }
        }
        line("ps = s;");
        const std::string predicate = !v.predicate.empty() ? v.predicate : s.predicate;
        if (!predicate.empty()) line("p0 = " + predicate + ";");
        const std::string a0 = !v.a0.empty() ? v.a0 : s.a0;
        if (!a0.empty()) line("a0 = " + a0 + ";");
        close();
    }

    // Tracks writes to r0.x: a vertex fetch indexed by r0.x after that reads a
    // computed index, not the vertex index.
    void note_write(uint32_t reg, uint32_t mask) {
        if (reg == 0 && (mask & 1)) vertex_index_overwritten_ = true;
    }

    // ------------------------------------------------------------------
    // Fetch

    // dst.<mask> = value.<swizzle> for a fetch destination swizzle.
    void fetch_result(uint32_t dst, uint32_t swizzle, const std::string& value) {
        // Build float4(f.x, 0, f.y, ...) from the selected parts, then write
        // the components that are not kept.
        std::string mask, parts;
        uint32_t written = 0;
        for (int i = 0; i < 4; ++i) {
            const uint32_t sel = (swizzle >> (3 * i)) & 7;
            if (i) parts += ", ";
            if (sel == 6) unsupported("an invalid fetch swizzle");
            if (sel == ucode::kFetchKeep) {
                parts += "0";
                continue;
            }
            written |= 1u << i;
            mask += kComponents[i];
            if (sel < 4) parts += std::string("f.") + kComponents[sel];
            else parts += sel == ucode::kFetchZero ? "0" : "1";
        }
        if (mask.empty()) return;
        line("float4 f = " + value + ";");
        const std::string result = parts == "f.x, f.y, f.z, f.w" ? "f" : "float4(" + parts + ")";
        line(reg(dst) + "." + mask + " = " + result + "." + mask + ";");
        note_write(dst, written);
    }

    void vertex_fetch(const VertexFetch& f, uint32_t slot) {
        line("// " + ucode::disassemble(f));
        if (p_.pixel) unsupported("a vertex fetch in a pixel shader");
        if (f.mini) unsupported("a mini vertex fetch");
        if (f.src_relative || f.dst_relative) unsupported("a vertex fetch relative to aL");
        if (f.src_register != 0 || f.src_swizzle != 0 || vertex_index_overwritten_)
            unsupported("a vertex fetch with a computed index");
        const xenos::VertexElement* element = nullptr;
        for (const auto& e : p_.vertex_elements)
            if (e.address == slot) element = &e;
        if (!element) unsupported(format("no vertex element for the fetch at slot %u", slot));
        const std::string name = "xe_in_" + semantic_name(element->usage, element->index);
        inputs_[input_location(element->usage, element->index)] = {name, semantic_name(element->usage, element->index)};

        open(f.predicated ? (f.predicate_condition ? "if (p0)" : "if (!p0)") : "");
        fetch_result(f.dst_register, f.dst_swizzle, name);
        close();
    }

    void texture_fetch(const TextureFetch& t) {
        line("// " + ucode::disassemble(t));
        if (t.src_relative || t.dst_relative) unsupported("a texture fetch relative to aL");
        if (t.unnormalized) unsupported("unnormalized texture coordinates");
        if (t.lod_bias) unsupported("a texture LOD bias");
        if (t.use_register_lod || t.use_register_gradients) unsupported("texture LOD or gradients from registers");
        if (p_.pixel && !t.use_computed_lod) unsupported("a pixel shader texture fetch without computed LOD");

        const uint32_t slot = t.const_index;
        std::string coord = reg(t.src_register) + ".";
        const int components = t.dimension == ucode::TextureDimension::D2 ? 2 : 3;
        for (int i = 0; i < components; ++i) coord += kComponents[(t.src_swizzle >> (2 * i)) & 3];
        const std::string offset = format("float2(%s, %s)", float_text(t.offset_x / 2.0).c_str(),
                                          float_text(t.offset_y / 2.0).c_str());

        std::string value;
        switch (t.opcode) {
            case ucode::FetchOpcode::TextureFetch: {
                std::string sampler = format("xe_sampler%u", slot);
                const bool point = t.mag_filter == 0 && t.min_filter == 0;
                if (point) {
                    point_samplers_.insert(slot);
                    sampler = format("xe_point_sampler%u", slot);
                } else if (t.mag_filter != 3 || t.min_filter != 3) {
                    unsupported("a texture filter override other than point");
                } else {
                    samplers_.insert(slot);
                }
                if (t.mip_filter != 3 && !(point && t.mip_filter == 0))
                    unsupported("a mip filter override without a point filter");
                if (t.dimension == ucode::TextureDimension::D2) {
                    use_texture(slot, ucode::TextureDimension::D2);
                    value = format("xe_tfetch_2d(xe_texture%u, %s, %s, %s)", slot, sampler.c_str(), coord.c_str(),
                                   offset.c_str());
                } else if (t.dimension == ucode::TextureDimension::Cube) {
                    if (t.offset_x || t.offset_y || t.offset_z) unsupported("a cube texture fetch with an offset");
                    use_texture(slot, ucode::TextureDimension::Cube);
                    value = format("xe_tfetch_cube(xe_texture%u, %s, %s)", slot, sampler.c_str(), coord.c_str());
                } else {
                    unsupported("a 1D or 3D texture fetch");
                }
                break;
            }
            case ucode::FetchOpcode::GetTextureWeights:
                if (t.dimension != ucode::TextureDimension::D2) unsupported("getWeights on a texture that is not 2D");
                if (t.mag_filter != 1 && t.mag_filter != 3) unsupported("getWeights with a point filter");
                use_texture(slot, ucode::TextureDimension::D2);
                value = format("xe_get_weights_2d(xe_texture%u, %s, %s)", slot, coord.c_str(), offset.c_str());
                break;
            default: unsupported(std::string("texture instruction ") + ucode::disassemble(t));
        }

        open(t.predicated ? (t.predicate_condition ? "if (p0)" : "if (!p0)") : "");
        fetch_result(t.dst_register, t.dst_swizzle, value);
        close();
    }

    static std::string float_text(double v) {
        char buffer[32];
        std::snprintf(buffer, sizeof(buffer), "%g", v);
        std::string s = buffer;
        if (s.find_first_of(".e") == std::string::npos) s += ".0";
        return s;
    }

    void use_texture(uint32_t slot, ucode::TextureDimension dimension) {
        const auto [it, fresh] = textures_.emplace(slot, dimension);
        if (!fresh && it->second != dimension) unsupported(format("texture %u is fetched as two kinds", slot));
    }

    // ------------------------------------------------------------------
    // The file

    std::string assemble(const std::string& comment) {
        std::string f;
        for (size_t pos = 0; pos < comment.size();) {
            const size_t end = comment.find('\n', pos);
            f += "// " + comment.substr(pos, end - pos) + "\n";
            pos = end == std::string::npos ? comment.size() : end + 1;
        }
        f += p_.pixel ? "#define XE_PIXEL_SHADER\n" : "#define XE_VERTEX_SHADER\n";
        f += "#include \"" + std::string(kHeaderName) + "\"\n\n";

        for (const auto& [slot, dimension] : textures_)
            f += format(dimension == ucode::TextureDimension::Cube ? "XE_TEXTURE_CUBE(%u)\n" : "XE_TEXTURE_2D(%u)\n",
                        slot);
        for (uint32_t slot : samplers_) f += format("XE_SAMPLER(%u)\n", slot);
        for (uint32_t slot : point_samplers_) f += format("XE_POINT_SAMPLER(%u)\n", slot);
        if (!textures_.empty()) f += "\n";

        // Literal constants: every one if constants are read relatively, as
        // any could be reached.
        for (const auto& [reg, bits] : p_.literals) {
            if (!uses_relative_with_literals_ && !literals_used_.count(reg)) continue;
            f += format("static const float4 xe_l%u = float4(%s, %s, %s, %s);\n", reg, float_literal(bits[0]).c_str(),
                        float_literal(bits[1]).c_str(), float_literal(bits[2]).c_str(),
                        float_literal(bits[3]).c_str());
        }
        if (uses_relative_constants_) {
            f += "\n// c[i + a0], with this shader's literal constants in place.\n";
            f += "float4 xe_c_relative_lit(int i)\n{\n";
            for (const auto& [reg, bits] : p_.literals) f += format("    if (i == %u) return xe_l%u;\n", reg, reg);
            f += "    return xe_c_relative(i);\n}\n";
        }
        if (!p_.literals.empty() || uses_relative_constants_) f += "\n";

        // Signature.
        std::vector<std::string> params;
        std::vector<std::string> prologue, epilogue;
        if (p_.pixel) {
            std::set<std::pair<Usage, uint32_t>> seen;
            for (const auto& i : p_.interpolators)
                if (!seen.insert({i.usage, i.index}).second)
                    unsupported(format("two interpolators are both %s (point sprite coordinates?)",
                                       semantic_name(i.usage, i.index).c_str()));
            for (const auto& i : p_.interpolators) {
                const std::string sem = semantic_name(i.usage, i.index);
                params.push_back(format("[[vk::location(%u)]] float4 xe_in_%s : %s",
                                        interpolator_location(i.usage, i.index), sem.c_str(), sem.c_str()));
                max_register_ = std::max(max_register_, i.reg);
                prologue.push_back(format("r%u = xe_in_%s;", i.reg, sem.c_str()));
            }
            params.push_back("out float4 xe_color0 : SV_Target0");
            epilogue.push_back("if (!xe_alpha_passes(oC0.w)) discard;");
            epilogue.push_back("xe_color0 = oC0;");
        } else {
            params.push_back("uint xe_vertex_index : SV_VertexID");
            for (const auto& [location, input] : inputs_)
                params.push_back(format("[[vk::location(%u)]] float4 %s : %s", location, input.first.c_str(),
                                        input.second.c_str()));
            prologue.push_back("r0.x = float(xe_vertex_index);");
            params.push_back("out float4 xe_position : SV_Position");
            epilogue.push_back("xe_position = XE_POSITION_FIXUP(oPos);");
            for (const auto& i : p_.interpolators) {
                const std::string sem = semantic_name(i.usage, i.index);
                params.push_back(format("[[vk::location(%u)]] out float4 xe_out_%s : %s",
                                        interpolator_location(i.usage, i.index), sem.c_str(), sem.c_str()));
                exports_.insert(i.reg);
                epilogue.push_back(format("xe_out_%s = o%u;", sem.c_str(), i.reg));
            }
        }

        f += "void main(\n";
        for (size_t i = 0; i < params.size(); ++i) f += "    " + params[i] + (i + 1 < params.size() ? ",\n" : ")\n");
        f += "{\n";
        const uint32_t registers = std::max(p_.register_count, max_register_ + 1);
        for (uint32_t r = 0; r < registers; ++r) f += format("    float4 r%u = float4(0, 0, 0, 0);\n", r);
        if (p_.pixel) {
            f += "    float4 oC0 = float4(0, 0, 0, 0);\n";
        } else {
            f += "    float4 oPos = float4(0, 0, 0, 0);\n";
            for (uint32_t e : exports_) f += format("    float4 o%u = float4(0, 0, 0, 0);\n", e);
            if (exports_point_size_) f += "    float4 oPts = float4(0, 0, 0, 0);  // point size: not used\n";
        }
        f += "    float ps = 0.0;\n    bool p0 = false;\n    int a0 = 0;\n";
        for (const std::string& l : prologue) f += "    " + l + "\n";
        f += "\n    do\n    {\n";
        f += out_;
        f += "    } while (false);\n\n";
        for (const std::string& l : epilogue) f += "    " + l + "\n";
        f += "}\n";
        return f;
    }

    const xenos::Program& p_;
    std::string out_;
    int indent_ = 2;
    uint32_t max_register_ = 0;
    bool vertex_index_overwritten_ = false;
    bool uses_relative_constants_ = false;
    bool uses_relative_with_literals_ = false;
    bool exports_point_size_ = false;
    std::set<uint32_t> literals_used_;
    std::set<uint32_t> exports_;
    std::map<uint32_t, ucode::TextureDimension> textures_;
    std::set<uint32_t> samplers_, point_samplers_;
    std::map<uint32_t, std::pair<std::string, std::string>> inputs_;  // location -> (name, semantic)
};

}  // namespace

bool translate(const xenos::Program& program, const std::string& comment, std::string& out, std::string& error) {
    try {
        out = Writer(program).run(comment);
        return true;
    } catch (const Unsupported& u) {
        error = u.what;
        return false;
    }
}

}  // namespace hlsl
