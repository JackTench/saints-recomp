//! Virtual memory: the game's own allocations of guest address space.

use super::abi::imports;
use super::heap::{self, Heap, State};
use super::status;

/// `AllocationType` and `FreeType` flags.
mod flags {
    pub const COMMIT: u32 = 0x1000;
    pub const RESERVE: u32 = 0x2000;
    pub const DECOMMIT: u32 = 0x4000;
    pub const RELEASE: u32 = 0x8000;
    pub const FREE: u32 = 0x1_0000;
    pub const PRIVATE: u32 = 0x2_0000;
    pub const RESET: u32 = 0x8_0000;
    pub const TOP_DOWN: u32 = 0x10_0000;
    /// 64 KiB pages.
    pub const LARGE_PAGES: u32 = 0x2000_0000;
}

/// Page protection that allows execution, which the console refuses for
/// allocated memory.
const PAGE_EXECUTE_ANY: u32 = 0xF0;

/// The heaps the game's virtual allocations come from.
pub struct Heaps {
    /// 4 KiB pages. Starts above the first 64 KiB, so no allocation is at 0.
    small: Heap,
    /// 64 KiB pages, up to the runtime's stack region.
    large: Heap,
}

impl Heaps {
    pub fn new() -> Heaps {
        Heaps {
            small: Heap::new(
                "4 KiB virtual",
                0x0001_0000,
                0x4000_0000 - 0x0001_0000,
                0x1000,
            ),
            large: Heap::new(
                "64 KiB virtual",
                0x4000_0000,
                crate::layout::STACK_REGION_BASE - 0x4000_0000,
                0x1_0000,
            ),
        }
    }

    /// The address space they cover, in bytes.
    pub fn size(&self) -> u32 {
        self.small.size() + self.large.size()
    }

    /// Bytes reserved (committed pages included) and committed, over both.
    pub fn usage(&self) -> (u64, u64) {
        let (small, large) = (self.small.usage(), self.large.usage());
        (small.0 + large.0, small.1 + large.1)
    }

    fn by_address(&self, address: u32) -> Option<&Heap> {
        [&self.small, &self.large]
            .into_iter()
            .find(|heap| heap.contains(address))
    }
}

imports! {
    /// Reserves and/or commits pages: at `*base` if it is not 0, else
    /// wherever they fit. Writes back the address and size of the pages.
    fn NtAllocateVirtualMemory(
        cx,
        base_ptr: u32,
        size_ptr: u32,
        allocation_type: u32,
        protect: u32,
        debug_memory: u32,
    ) -> u32 {
        let mem = cx.mem;
        let heaps = &super::get().vm;
        let base = mem.load_u32(base_ptr);
        let size = mem.load_u32(size_ptr);

        if size == 0 || allocation_type & (flags::COMMIT | flags::RESERVE | flags::RESET) == 0 {
            return status::INVALID_PARAMETER;
        }
        if allocation_type & flags::RESET != 0 {
            // Only says the contents may be discarded: keeping them is fine.
            return if allocation_type == flags::RESET { status::SUCCESS } else { status::INVALID_PARAMETER };
        }
        if protect & PAGE_EXECUTE_ANY != 0 {
            return status::ACCESS_DENIED;
        }
        let page_size = if allocation_type & flags::LARGE_PAGES != 0 { 0x1_0000 } else { 0x1000 };
        let reserve = allocation_type & flags::RESERVE != 0;
        let commit = allocation_type & flags::COMMIT != 0;

        let result = if base != 0 {
            let Some(heap) = heaps.by_address(base) else {
                return status::INVALID_PARAMETER;
            };
            if heap.page_size() != page_size {
                return status::ACCESS_DENIED;
            }
            heap.allocate_fixed(mem, base, size, reserve, commit, protect)
        } else {
            let heap = if page_size == 0x1000 { &heaps.small } else { &heaps.large };
            let top_down = allocation_type & flags::TOP_DOWN != 0;
            // Without a base, committing reserves too.
            heap.allocate(mem, size, page_size, commit, top_down, protect)
        };
        match result {
            Ok((address, size)) => {
                mem.store_u32(base_ptr, address);
                mem.store_u32(size_ptr, size);
                status::SUCCESS
            }
            Err(_) => status::NO_MEMORY,
        }
    }

    /// Decommits pages, or releases a whole region from its base. Writes back
    /// the address and size freed.
    fn NtFreeVirtualMemory(cx, base_ptr: u32, size_ptr: u32, free_type: u32, debug_memory: u32) -> u32 {
        let mem = cx.mem;
        let base = mem.load_u32(base_ptr);
        let size = mem.load_u32(size_ptr);
        let Some(heap) = super::get().vm.by_address(base) else {
            return status::MEMORY_NOT_ALLOCATED;
        };
        let result = match free_type {
            flags::DECOMMIT => {
                // A size of 0 means the rest of the region.
                let size = match size {
                    0 => match heap.query(base) {
                        Ok(region) if region.state != State::Free => {
                            region.allocation_base + region_size(heap, region.allocation_base) - base
                        }
                        _ => return status::MEMORY_NOT_ALLOCATED,
                    },
                    size => size,
                };
                heap.decommit(mem, base, size)
            }
            flags::RELEASE => heap.release(mem, base).map(|size| (base, size)),
            _ => return status::INVALID_PARAMETER,
        };
        match result {
            Ok((address, size)) => {
                mem.store_u32(base_ptr, address);
                mem.store_u32(size_ptr, size);
                status::SUCCESS
            }
            Err(heap::Error::InvalidRange) => status::INVALID_PARAMETER,
            Err(_) => status::MEMORY_NOT_ALLOCATED,
        }
    }

    /// Fills a `MEMORY_BASIC_INFORMATION` about the pages from `address`:
    /// `{base, allocation base, allocation protect, size, state, protect,
    /// type}`, 32 bits each.
    fn NtQueryVirtualMemory(cx, address: u32, info: u32) -> u32 {
        let Some(region) = super::get().vm.by_address(address).and_then(|heap| heap.query(address).ok()) else {
            return status::INVALID_PARAMETER;
        };
        let (state, kind) = match region.state {
            State::Free => (flags::FREE, 0),
            State::Reserved => (flags::RESERVE, flags::PRIVATE),
            State::Committed => (flags::COMMIT, flags::PRIVATE),
        };
        let fields = [
            region.base,
            region.allocation_base,
            region.allocation_protect,
            region.size,
            state,
            region.protect,
            kind,
        ];
        for (i, value) in fields.into_iter().enumerate() {
            cx.mem.store_u32(info + i as u32 * 4, value);
        }
        status::SUCCESS
    }
}

/// Size of the region starting at `base`, from its pages' descriptions.
fn region_size(heap: &Heap, base: u32) -> u32 {
    let mut end = base;
    while let Ok(region) = heap.query(end) {
        if region.state == State::Free || region.allocation_base != base {
            break;
        }
        end += region.size;
    }
    end - base
}
