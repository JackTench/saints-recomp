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

/// Physical memory: the console's 512 MiB of RAM. The guest reaches it
/// through three views at the top of the address space, each a window on all
/// of it, so guest address `view + p` is physical address `p` in every one
/// (memory.rs maps them onto the same host memory). The kernel hands it out
/// in a different page size from each view: 64 KiB, 16 MiB and 4 KiB.
///
/// On the console (as Xenia models it) the 0xE0000000 view is offset by one
/// page: it starts at physical 0x1000. That is left out here, because Windows
/// maps views only at 64 KiB offsets and the recompiled code adds no offset
/// of its own; on every host `view + p` is `p`, and MmGetPhysicalAddress must
/// agree.
pub const PHYSICAL_MEMORY_SIZE: u32 = 0x2000_0000;
pub const PHYSICAL_VIEW_64K: u32 = 0xA000_0000;
pub const PHYSICAL_VIEW_16M: u32 = 0xC000_0000;
pub const PHYSICAL_VIEW_4K: u32 = 0xE000_0000;
pub const PHYSICAL_VIEWS: [u32; 3] = [PHYSICAL_VIEW_64K, PHYSICAL_VIEW_16M, PHYSICAL_VIEW_4K];

const _: () = assert!(
    FUNCTION_TABLE_BASE as u64 + FUNCTION_TABLE_SIZE as u64 <= PHYSICAL_VIEW_64K as u64,
    "function table runs into the physical memory views"
);
const _: () = assert!(
    PHYSICAL_VIEW_64K + PHYSICAL_MEMORY_SIZE == PHYSICAL_VIEW_16M
        && PHYSICAL_VIEW_16M + PHYSICAL_MEMORY_SIZE == PHYSICAL_VIEW_4K
        && PHYSICAL_VIEW_4K as u64 + PHYSICAL_MEMORY_SIZE as u64 == 1 << 32,
    "the physical views are contiguous, up to the end of guest memory"
);
