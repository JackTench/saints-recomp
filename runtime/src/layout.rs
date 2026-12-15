//! Where things live in guest memory.
//!
//! The image and code addresses come from the recompiled code itself
//! (build/recomp/ppc_config.h, read by build.rs), so they always match the
//! code the runtime links.

#[allow(
    dead_code,
    reason = "generated: every constant of ppc_config.h, used or not"
)]
mod ppc_config {
    include!(concat!(env!("OUT_DIR"), "/ppc_config.rs"));
}

pub use ppc_config::{PPC_CODE_BASE, PPC_CODE_SIZE, PPC_IMAGE_BASE, PPC_IMAGE_SIZE};

/// Table of host function pointers for indirect calls, right after the image:
/// one 8-byte slot per 4-byte guest instruction in the code range. The
/// recompiled code reads it itself (XenonRecomp's `PPC_LOOKUP_FUNC`), so this
/// address is fixed by the code, and the guest must never be given it.
pub const FUNCTION_TABLE_BASE: u32 = PPC_IMAGE_BASE + PPC_IMAGE_SIZE;
pub const FUNCTION_TABLE_SIZE: u32 = PPC_CODE_SIZE * 2;

// The table must fit in the 32-bit guest space without wrapping.
const _: () = assert!(
    FUNCTION_TABLE_BASE as u64 + FUNCTION_TABLE_SIZE as u64 <= 1 << 32,
    "function table runs past the end of guest memory"
);

// Regions the runtime allocates guest memory from for itself (kernel/heap.rs).
// The game's own allocations (NtAllocateVirtualMemory and friends) must stay
// out of them.

/// Guest thread stacks, where Xenia puts them.
pub const STACK_REGION_BASE: u32 = 0x7000_0000;
pub const STACK_REGION_SIZE: u32 = 0x0F00_0000;

/// The runtime's own structures in guest memory: per-thread blocks, kernel
/// variables, the module's loader data. Ends below the GPU's registers
/// (0x7FC80000).
pub const SYSTEM_REGION_BASE: u32 = 0x7F00_0000;
pub const SYSTEM_REGION_SIZE: u32 = 0x00C0_0000;

const _: () = assert!(STACK_REGION_BASE + STACK_REGION_SIZE <= SYSTEM_REGION_BASE);
const _: () = assert!(SYSTEM_REGION_BASE + SYSTEM_REGION_SIZE <= 0x7FC8_0000);
