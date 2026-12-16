//! Physical memory: what the game allocates by physical address (for the GPU
//! and other hardware), and reaches through the views (crate::layout). One
//! heap of physical pages serves all three views: an allocation is committed
//! in every one, and its address is given in the view of its page size.

use super::abi::imports;
use super::heap::Heap;
use crate::layout::{PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEW_4K, PHYSICAL_VIEW_16M, PHYSICAL_VIEW_64K};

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
        // From the top down, as Xenia allocates physical memory.
        match super::get().physical.allocate_in(
            cx.mem, size, alignment, min_address, max_address, true, true, protect,
        ) {
            Ok((physical, _)) => view + physical,
            Err(_) => 0,
        }
    }
}
