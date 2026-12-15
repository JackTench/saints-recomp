// The recompiled code's function list, for the runtime to build the function
// table from (runtime/src/function_table.rs).
//
// XenonRecomp declares PPCFuncMappings with C++ linkage, whose symbol name
// differs between compilers (MSVC mangles variables); these give the Rust
// side plain C names. Referencing this file is also what links the recompiled
// code in: PPCFuncMappings refers to every function.
#include "ppc_recomp_shared.h"

// Every recompiled function, ending with { 0, nullptr }.
extern "C" const PPCFuncMapping* saints_recomp_func_mappings()
{
    return PPCFuncMappings;
}

// The host function the recompiled code calls for an indirect call to guest
// address `guest`: the generated code's own table lookup, so the runtime's
// tests can check the table is laid out the way the code reads it.
extern "C" PPCFunc* saints_recomp_lookup_func(uint8_t* base, uint32_t guest)
{
    return PPC_LOOKUP_FUNC(base, guest);
}
