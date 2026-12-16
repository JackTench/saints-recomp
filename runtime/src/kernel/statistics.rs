//! Memory statistics (`MmQueryStatistics`), which the game's
//! `GlobalMemoryStatus` reads to see how much memory it has.
//!
//! The console's 512 MiB of RAM backs everything committed: the game's
//! virtual and physical allocations, thread stacks, the image and the
//! kernel. The runtime does not hold itself to that limit, but the figures
//! are worked out from its heaps as if it did, so they match what the game
//! has allocated. Where the runtime keeps no count (the kernel's own pages)
//! they are Xenia's.

use super::abi::imports;
use super::status;
use crate::layout::{PHYSICAL_MEMORY_SIZE, PPC_IMAGE_SIZE};

/// The page the statistics count in.
const PAGE_SIZE: u64 = 0x1000;

/// Pages the kernel itself keeps, as Xenia reports them.
const KERNEL_PAGES: u32 = 0x300;

/// `MM_STATISTICS`: 32-bit big-endian fields, as Xenia lays it out. A title
/// section and a system section follow the totals, alike.
mod stats {
    pub const SIZE: u32 = 0x68;
    pub const LENGTH: u32 = 0x00;
    pub const TOTAL_PHYSICAL_PAGES: u32 = 0x04;
    pub const KERNEL_PAGES: u32 = 0x08;
    pub const TITLE: u32 = 0x0C;
    #[allow(dead_code, reason = "left zero: the system's own use is not modelled")]
    pub const SYSTEM: u32 = 0x38;
    pub const HIGHEST_PHYSICAL_PAGE: u32 = 0x64;

    /// Offsets in a section.
    pub mod section {
        pub const AVAILABLE_PAGES: u32 = 0x00;
        pub const TOTAL_VIRTUAL_MEMORY_BYTES: u32 = 0x04;
        pub const RESERVED_VIRTUAL_MEMORY_BYTES: u32 = 0x08;
        pub const PHYSICAL_PAGES: u32 = 0x0C;
        pub const POOL_PAGES: u32 = 0x10;
        pub const STACK_PAGES: u32 = 0x14;
        pub const IMAGE_PAGES: u32 = 0x18;
        // 0x1C heap pages, 0x24 page table pages and 0x28 cache pages are
        // left zero: the runtime has none of them.
        pub const VIRTUAL_PAGES: u32 = 0x20;
    }
}

/// Bytes in pages of `PAGE_SIZE`, rounded up.
fn pages(bytes: u64) -> u32 {
    bytes.div_ceil(PAGE_SIZE) as u32
}

imports! {
    /// Fills the `MM_STATISTICS` at `stats_ptr`, whose length field the
    /// caller sets to the structure's size first.
    fn MmQueryStatistics(cx, stats_ptr: u32) -> u32 {
        if stats_ptr == 0 {
            return status::INVALID_PARAMETER;
        }
        if cx.mem.load_u32(stats_ptr + stats::LENGTH) != stats::SIZE {
            return status::BUFFER_TOO_SMALL;
        }
        let kernel = super::get();
        let (virtual_reserved, virtual_committed) = kernel.vm.usage();
        let physical = pages(kernel.physical.usage().1);
        let pool = pages(kernel.system.usage().1);
        let stack = pages(kernel.stacks.usage().1);
        let image = pages(PPC_IMAGE_SIZE as u64);
        let virtual_pages = pages(virtual_committed);

        let total = pages(PHYSICAL_MEMORY_SIZE as u64);
        let used = KERNEL_PAGES + physical + pool + stack + image + virtual_pages;

        let mem = cx.mem;
        mem.fill(stats_ptr, stats::SIZE, 0);
        mem.store_u32(stats_ptr + stats::LENGTH, stats::SIZE);
        mem.store_u32(stats_ptr + stats::TOTAL_PHYSICAL_PAGES, total);
        mem.store_u32(stats_ptr + stats::KERNEL_PAGES, KERNEL_PAGES);
        mem.store_u32(stats_ptr + stats::HIGHEST_PHYSICAL_PAGE, total - 1);

        use stats::section as s;
        let title = stats_ptr + stats::TITLE;
        mem.store_u32(title + s::AVAILABLE_PAGES, total.saturating_sub(used));
        mem.store_u32(title + s::TOTAL_VIRTUAL_MEMORY_BYTES, kernel.vm.size());
        mem.store_u32(title + s::RESERVED_VIRTUAL_MEMORY_BYTES, virtual_reserved as u32);
        mem.store_u32(title + s::PHYSICAL_PAGES, physical);
        mem.store_u32(title + s::POOL_PAGES, pool);
        mem.store_u32(title + s::STACK_PAGES, stack);
        mem.store_u32(title + s::IMAGE_PAGES, image);
        mem.store_u32(title + s::VIRTUAL_PAGES, virtual_pages);
        status::SUCCESS
    }
}
