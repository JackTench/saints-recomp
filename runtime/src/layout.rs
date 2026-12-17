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
pub const STACK_REGION_SIZE: u32 = 0x0E00_0000;

/// The runtime's own structures in guest memory: per-thread blocks, kernel
/// variables, the module's loader data. Ends where the console's hardware
/// addresses start.
pub const SYSTEM_REGION_BASE: u32 = 0x7E00_0000;
pub const SYSTEM_REGION_SIZE: u32 = 0x0100_0000;

/// From here to 0x80000000 are the console's own addresses, which the game
/// uses directly: the CPU side of the GPU's window onto the CPU
/// ([`GPU_WINDOW_BASE`]), the range the game locks into the L2 cache
/// ([`L2_LOCK_REGION_BASE`]), the GPU's registers (0x7FC80000, see
/// crate::gpu::registers) and the XMA audio decoder's (0x7FEA0000, see
/// crate::kernel::xma).
pub const HARDWARE_REGION_BASE: u32 = 0x7F00_0000;

/// The CPU addresses the GPU can write to through its window (Direct3D gives
/// each of its worker threads a mailbox here that the GPU writes).
pub const GPU_WINDOW_BASE: u32 = HARDWARE_REGION_BASE;
pub const GPU_WINDOW_SIZE: u32 = 0x0010_0000;

/// Where the game may lock memory into the L2 cache (`KeLockL2`), up to the
/// GPU's registers.
pub const L2_LOCK_REGION_BASE: u32 = GPU_WINDOW_BASE + GPU_WINDOW_SIZE;
pub const L2_LOCK_REGION_END: u32 = 0x7FC8_0000;

const _: () = assert!(STACK_REGION_BASE + STACK_REGION_SIZE <= SYSTEM_REGION_BASE);
const _: () = assert!(SYSTEM_REGION_BASE + SYSTEM_REGION_SIZE <= HARDWARE_REGION_BASE);

/// Physical memory: the console's 512 MiB of RAM. The guest reaches it
/// through three views at the top of the address space, each a window on all
/// of it (memory.rs maps them onto the same host memory). The kernel hands it
/// out in a different page size from each view: 64 KiB, 16 MiB and 4 KiB.
///
/// In the 0xA0000000 and 0xC0000000 views, guest address `view + p` is
/// physical address `p`. The 0xE0000000 view is one page further in, as on
/// the console: `0xE0000000 + n` is physical `n + 0x1000`, so its last page
/// is past the end of physical memory, and physical page 0 is not in it.
/// Direct3D inlines that offset when it gives the GPU addresses.
///
/// Each view is mapped at its own address in host memory, from physical 0
/// (Windows maps views only at 64 KiB offsets), so the offset is made on the
/// way from guest to host address instead: [`host_offset`] adds it, in the
/// runtime and in the recompiled code (`PPC_HOST` in XenonRecomp's
/// ppc_context.h).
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

/// How far into physical memory the 0xE0000000 view starts.
pub const PHYSICAL_VIEW_4K_OFFSET: u32 = 0x1000;

/// Host address space reserved past the 4 GiB of guest addresses, which the
/// top page of the 0xE0000000 view reaches (see [`host_offset`]): one 64 KiB
/// unit, the coarsest any host reserves in. Never accessible.
pub const HOST_TAIL_SIZE: usize = 0x1_0000;

/// Where guest address `address` is, from the start of guest memory in host
/// memory. Must agree with `PPC_HOST` in XenonRecomp's ppc_context.h.
pub const fn host_offset(address: u32) -> usize {
    let shift = if address >= PHYSICAL_VIEW_4K {
        PHYSICAL_VIEW_4K_OFFSET
    } else {
        0
    };
    address as usize + shift as usize
}

/// The guest address whose host offset is `offset`, if any.
pub const fn guest_address(offset: usize) -> Option<u32> {
    let view_4k = PHYSICAL_VIEW_4K as usize;
    let shift = PHYSICAL_VIEW_4K_OFFSET as usize;
    if offset < view_4k {
        Some(offset as u32)
    } else if offset < view_4k + shift {
        // Physical page 0 as mapped at the 0xE0000000 view: no guest address.
        None
    } else if offset - shift <= u32::MAX as usize {
        Some((offset - shift) as u32)
    } else {
        None
    }
}

/// The guest address of physical address `physical` in `view`, which must be
/// one of [`PHYSICAL_VIEWS`]. None if that view does not show it.
pub const fn view_address(view: u32, physical: u32) -> Option<u32> {
    if physical >= PHYSICAL_MEMORY_SIZE {
        return None;
    }
    if view == PHYSICAL_VIEW_4K {
        if physical < PHYSICAL_VIEW_4K_OFFSET {
            None
        } else {
            Some(view + physical - PHYSICAL_VIEW_4K_OFFSET)
        }
    } else {
        Some(view + physical)
    }
}

/// The physical address guest address `address` reaches, as the console
/// reports it (`MmGetPhysicalAddress`). None outside the physical views, and
/// for the top page of the 0xE0000000 view, past the end of physical memory.
pub const fn physical_address(address: u32) -> Option<u32> {
    if address < PHYSICAL_VIEW_64K {
        return None;
    }
    let physical = if address >= PHYSICAL_VIEW_4K {
        address - PHYSICAL_VIEW_4K + PHYSICAL_VIEW_4K_OFFSET
    } else {
        (address - PHYSICAL_VIEW_64K) % PHYSICAL_MEMORY_SIZE
    };
    if physical < PHYSICAL_MEMORY_SIZE {
        Some(physical)
    } else {
        None
    }
}

/// The physical address a GPU address names: physical already, or a
/// virtual one in a physical view, which Direct3D's objects hold for some
/// textures and buffers and converts as it writes commands.
pub const fn gpu_physical(address: u32) -> u32 {
    if address < PHYSICAL_MEMORY_SIZE {
        return address;
    }
    match physical_address(address) {
        Some(physical) => physical,
        None => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_4k_view_is_one_page_into_physical_memory() {
        assert_eq!(host_offset(0x8000_0000), 0x8000_0000);
        assert_eq!(host_offset(0xDFFF_FFFF), 0xDFFF_FFFF);
        assert_eq!(host_offset(0xE000_0000), 0xE000_1000);
        assert_eq!(host_offset(0xFFFF_FFFF), 0x1_0000_0FFF);
        assert!(host_offset(u32::MAX) < (1 << 32) + HOST_TAIL_SIZE);

        assert_eq!(physical_address(0xA001_0000), Some(0x1_0000));
        assert_eq!(physical_address(0xC001_0000), Some(0x1_0000));
        assert_eq!(physical_address(0xE9C1_6000), Some(0x09C1_7000));
        assert_eq!(physical_address(0xFFFF_F000), None);
        assert_eq!(physical_address(0x8200_0000), None);

        assert_eq!(
            view_address(PHYSICAL_VIEW_4K, 0x09C1_7000),
            Some(0xE9C1_6000)
        );
        assert_eq!(view_address(PHYSICAL_VIEW_4K, 0), None);
        assert_eq!(view_address(PHYSICAL_VIEW_16M, 0), Some(0xC000_0000));
        assert_eq!(view_address(PHYSICAL_VIEW_64K, PHYSICAL_MEMORY_SIZE), None);

        for address in [
            0u32,
            0x9FFF_FFFF,
            0xA000_0000,
            0xDFFF_FFFF,
            0xE000_0000,
            0xFFFF_FFFF,
        ] {
            assert_eq!(guest_address(host_offset(address)), Some(address));
        }
        assert_eq!(guest_address(0xE000_0800), None);
    }

    #[test]
    fn views_and_physical_addresses_agree() {
        for view in PHYSICAL_VIEWS {
            for physical in [0x1000, 0x10_0000, PHYSICAL_MEMORY_SIZE - 0x1000] {
                let address = view_address(view, physical).unwrap();
                assert_eq!(physical_address(address), Some(physical));
                // Every view reaches the same host memory for a physical page.
                assert_eq!(host_offset(address) - view as usize, physical as usize);
            }
        }
    }
}
