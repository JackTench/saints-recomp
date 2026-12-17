//! Physical memory: what the game allocates by physical address (for the GPU
//! and other hardware), and reaches through the views (crate::layout). One
//! heap of physical pages serves all three views: an allocation is committed
//! in every one, and its address is given in the view of its page size. The
//! alignment asked for is of the physical address, which in the 0xE0000000
//! view is one page from the guest address, as on the console.

use super::abi::imports;
use super::heap::Heap;
use crate::layout::{
    PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEW_4K, PHYSICAL_VIEW_4K_OFFSET, PHYSICAL_VIEW_16M,
    PHYSICAL_VIEW_64K, physical_address, view_address,
};

/// In an allocation's protection: 64 KiB pages, from the 0xA0000000 view.
const MEM_LARGE_PAGES: u32 = 0x2000_0000;
/// In an allocation's protection: 16 MiB pages, from the 0xC0000000 view.
const MEM_16MB_PAGES: u32 = 0x8000_0000;

const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;

/// The physical page heap, in the smallest page size any view uses.
pub fn heap() -> Heap {
    Heap::physical("physical", PHYSICAL_MEMORY_SIZE, 0x1000)
}

imports! {
    /// Allocates and commits `size` bytes of physical memory, inside
    /// physical addresses `min_address..=max_address` and at a multiple of
    /// `alignment`, in the page size `protect` asks for (4 KiB unless it
    /// says otherwise). Returns its address in that page size's view, or 0
    /// if there is no room.
    fn MmAllocatePhysicalMemoryEx(
        cx,
        flags: u32,
        size: u32,
        protect: u32,
        min_address: u32,
        max_address: u32,
        alignment: u32,
    ) -> u32 {
        // PAGE_NOCACHE and PAGE_WRITECOMBINE may come with these; they only
        // matter to the console's caches.
        if protect & (PAGE_READONLY | PAGE_READWRITE) == 0 {
            return 0;
        }
        let (page_size, view) = if protect & MEM_LARGE_PAGES != 0 {
            (0x1_0000, PHYSICAL_VIEW_64K)
        } else if protect & MEM_16MB_PAGES != 0 {
            (0x100_0000, PHYSICAL_VIEW_16M)
        } else {
            (0x1000, PHYSICAL_VIEW_4K)
        };
        let (Some(size), Some(alignment)) = (
            size.checked_next_multiple_of(page_size),
            alignment.max(page_size).checked_next_multiple_of(page_size),
        ) else {
            return 0;
        };
        let protect = protect & !(MEM_LARGE_PAGES | MEM_16MB_PAGES);
        // The 0xE0000000 view does not show physical page 0.
        let min_address = if view == PHYSICAL_VIEW_4K {
            min_address.max(PHYSICAL_VIEW_4K_OFFSET)
        } else {
            min_address
        };
        // From the top down, as Xenia allocates physical memory.
        match super::get().physical.allocate_in(
            cx.mem, size, alignment, min_address, max_address, true, true, protect,
        ) {
            Ok((physical, _)) => view_address(view, physical).unwrap_or(0),
            Err(_) => 0,
        }
    }

    /// Frees physical memory `MmAllocatePhysicalMemoryEx` gave, by its
    /// address in any of the physical views. `kind` is unused, as in Xenia.
    /// An address that is not the start of an allocation is reported and
    /// left alone.
    fn MmFreePhysicalMemory(cx, kind: u32, address: u32) {
        let _ = kind;
        let Some(physical) = physical_address(address) else {
            eprintln!("warning: MmFreePhysicalMemory({address:#010X}): not in a physical view");
            return;
        };
        if let Err(err) = super::get().physical.release(cx.mem, physical) {
            eprintln!("warning: MmFreePhysicalMemory({address:#010X}): {err:?}");
        }
    }

    /// Sets the protection of the physical memory at `address..address +
    /// size` (in one of the physical views) to `protect`, as
    /// `MmAllocatePhysicalMemoryEx` takes it. The game turns write
    /// combining on for buffers it fills for the GPU. Recorded only: the
    /// host does not enforce guest protection, and caching does not apply.
    /// As in Xenia, other addresses, and pages that are not committed, are
    /// left alone.
    fn MmSetAddressProtect(cx, address: u32, size: u32, protect: u32) {
        let _ = cx;
        let protect = protect & !(MEM_LARGE_PAGES | MEM_16MB_PAGES);
        if protect == 0 {
            return;
        }
        let Some(physical) = physical_address(address) else {
            return;
        };
        if let Err(err) = super::get().physical.protect(physical, size, protect) {
            eprintln!(
                "warning: MmSetAddressProtect({address:#010X}, {size:#X}, {protect:#X}): {err:?}"
            );
        }
    }

    /// The physical address an address in one of the physical views reaches,
    /// as the GPU is given it. Virtual memory has no physical address here
    /// (it is not physical memory), so asking for one stops the program.
    fn MmGetPhysicalAddress(cx, address: u32) -> u32 {
        physical_address(address).unwrap_or_else(|| {
            eprintln!(
                "error: MmGetPhysicalAddress of {address:#010X}, which is not in a physical \
                 view, called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        })
    }
}
