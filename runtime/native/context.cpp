// The layout of XenonRecomp's PPCContext as the recompiled code sees it, for
// the runtime's test that its Rust mirror (runtime/src/context.rs) matches.
#include "ppc_recomp_shared.h"

#include <cstddef>

namespace
{
struct Field
{
    const char* name;
    size_t offset;
};

#define FIELD(name) { #name, offsetof(PPCContext, name) }

// Every field around which the layout could shift: the first and last of each
// run of same-typed registers, and every field of another type. The runs
// between them are uniform, so these pin down every register.
const Field kFields[] = {
    FIELD(r3), FIELD(r0), FIELD(r1), FIELD(r2), FIELD(r4), FIELD(r10),
    FIELD(r11), FIELD(r12), FIELD(r13), FIELD(r14), FIELD(r31),
    FIELD(lr), FIELD(ctr), FIELD(xer), FIELD(reserved), FIELD(msr),
    FIELD(cr0), FIELD(cr7), FIELD(fpscr),
    FIELD(f0), FIELD(f1), FIELD(f13), FIELD(f14), FIELD(f31),
    FIELD(v0), FIELD(v13), FIELD(v14), FIELD(v31), FIELD(v32), FIELD(v63),
    FIELD(v64), FIELD(v127),
    { nullptr, 0 },
};

#undef FIELD
} // namespace

struct ContextLayout
{
    size_t size;
    size_t align;
    // Ends with a null name.
    const Field* fields;
};

extern "C" const ContextLayout* saints_recomp_context_layout()
{
    static const ContextLayout layout = { sizeof(PPCContext), alignof(PPCContext), kFields };
    return &layout;
}
