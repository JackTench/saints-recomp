//! Heaps: regions of guest address space, managed in pages as the console's
//! kernel manages virtual memory. Each page is free, reserved or committed;
//! a run of pages reserved together is a region, which is released as one.
//!
//! Only committed pages are backed by host memory. Pages are decommitted
//! when they stop being committed, so a page always reads zero when it is
//! committed afresh, as on NT; committing a committed page keeps it.
//!
//! A heap is of guest address space, or of physical memory: then its
//! addresses are physical, and committing a page commits it in every view.

use std::io;
use std::sync::Mutex;

use crate::memory::GuestMemory;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Free,
    Reserved,
    Committed,
}

#[derive(Clone, Copy, Debug, Default)]
struct Page {
    state: State,
    /// Index of the first page of the region this page is in (not free).
    region: u32,
    /// Pages in the region; kept on the region's first page.
    region_pages: u32,
    /// Guest protection the region was reserved with, and the page's own.
    region_protect: u32,
    protect: u32,
}

/// What `NtQueryVirtualMemory` reports about an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The page holding the address.
    pub base: u32,
    /// The region's first page, and its protection when reserved (0 if free).
    pub allocation_base: u32,
    pub allocation_protect: u32,
    /// Bytes from `base` in pages with the same state and protection.
    pub size: u32,
    pub state: State,
    pub protect: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The heap does not cover the address, or the range is not one the
    /// operation applies to.
    InvalidRange,
    /// Part of the range is in use (reserving), or not reserved (committing,
    /// decommitting).
    Conflict,
    NoSpace,
}

/// What a heap's addresses are, and so how its pages are committed.
#[derive(Clone, Copy, Debug)]
enum Backing {
    Virtual,
    Physical,
}

pub struct Heap {
    name: &'static str,
    backing: Backing,
    base: u32,
    page_size: u32,
    pages: Mutex<Vec<Page>>,
}

impl Heap {
    /// A heap over guest addresses `base..base + size`, in pages of
    /// `page_size`: a power of two, at least the host's page.
    pub fn new(name: &'static str, base: u32, size: u32, page_size: u32) -> Heap {
        Heap::with_backing(name, Backing::Virtual, base, size, page_size)
    }

    /// A heap over physical addresses `0..size`, in pages of `page_size`.
    pub fn physical(name: &'static str, size: u32, page_size: u32) -> Heap {
        Heap::with_backing(name, Backing::Physical, 0, size, page_size)
    }

    fn with_backing(
        name: &'static str,
        backing: Backing,
        base: u32,
        size: u32,
        page_size: u32,
    ) -> Heap {
        assert!(
            page_size.is_power_of_two(),
            "{name}: page size {page_size:#X}"
        );
        assert!(
            base % page_size == 0 && size % page_size == 0,
            "{name}: unaligned region"
        );
        assert!(
            base as u64 + size as u64 <= 1 << 32,
            "{name}: past the end of guest memory"
        );
        Heap {
            name,
            backing,
            base,
            page_size,
            pages: Mutex::new(vec![Page::default(); (size / page_size) as usize]),
        }
    }

    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    /// The heap's size in bytes.
    pub fn size(&self) -> u32 {
        self.pages.lock().unwrap().len() as u32 * self.page_size
    }

    pub fn contains(&self, address: u32) -> bool {
        let pages = self.pages.lock().unwrap().len() as u64;
        address >= self.base && ((address - self.base) as u64) < pages * self.page_size as u64
    }

    /// Reserves, and if `commit` also commits, a new region of at least
    /// `size` bytes at a multiple of `align` (raised to the page size), the
    /// lowest that fits or with `top_down` the highest. Returns its address
    /// and size.
    pub fn allocate(
        &self,
        mem: &GuestMemory,
        size: u32,
        align: u32,
        commit: bool,
        top_down: bool,
        protect: u32,
    ) -> Result<(u32, u32), Error> {
        self.allocate_in(mem, size, align, 0, u32::MAX, commit, top_down, protect)
    }

    /// As [`allocate`](Self::allocate), in the pages that lie entirely
    /// inside addresses `low..=high`.
    #[allow(clippy::too_many_arguments, reason = "allocate's, and a range")]
    pub fn allocate_in(
        &self,
        mem: &GuestMemory,
        size: u32,
        align: u32,
        low: u32,
        high: u32,
        commit: bool,
        top_down: bool,
        protect: u32,
    ) -> Result<(u32, u32), Error> {
        let count = self.page_count(size);
        let step = (align.max(self.page_size) / self.page_size) as usize;
        let mut pages = self.pages.lock().unwrap();
        // The pages of the range, from one at a multiple of `step`.
        let page_size = self.page_size as u64;
        let lo = (low.saturating_sub(self.base) as u64)
            .div_ceil(page_size)
            .next_multiple_of(step as u64);
        let hi = ((high as u64 + 1).saturating_sub(self.base as u64) / page_size)
            .min(pages.len() as u64);
        if count == 0 || lo >= hi || count as u64 > hi - lo {
            return Err(Error::NoSpace);
        }
        let (lo, hi) = (lo as usize, hi as usize);

        let first = lo + find_free(&pages[lo..hi], count, step, top_down).ok_or(Error::NoSpace)?;
        self.reserve(&mut pages, first, count, protect);
        if commit {
            self.commit(mem, &mut pages, first, count, protect);
        }
        Ok((self.address(first), count as u32 * self.page_size))
    }

    /// The runtime's own allocations: a committed, zeroed block. Panics on
    /// host failure, returns an error when the heap is full.
    pub fn alloc(&self, mem: &GuestMemory, size: u32, align: u32) -> io::Result<u32> {
        self.allocate(mem, size, align, true, false, PAGE_READWRITE)
            .map(|(address, _)| address)
            .map_err(|err| {
                io::Error::new(
                    io::ErrorKind::OutOfMemory,
                    format!("{} heap: {err:?}", self.name),
                )
            })
    }

    /// The pages covering `address..address + size`: reserves them as a new
    /// region if `reserve`, which needs them all free; commits them if
    /// `commit`, which needs them reserved (or reserved just now). Returns
    /// the first page's address and the size of the pages.
    pub fn allocate_fixed(
        &self,
        mem: &GuestMemory,
        address: u32,
        size: u32,
        reserve: bool,
        commit: bool,
        protect: u32,
    ) -> Result<(u32, u32), Error> {
        let mut pages = self.pages.lock().unwrap();
        let (first, count) = self.range(&pages, address, size)?;
        let range = &pages[first..first + count];
        if reserve && !range.iter().all(|p| p.state == State::Free) {
            // NT lets MEM_RESERVE | MEM_COMMIT commit a range that is already
            // reserved; anything else in use is a conflict.
            if !(commit && range.iter().all(|p| p.state != State::Free) && same_region(range)) {
                return Err(Error::Conflict);
            }
        } else if reserve {
            self.reserve(&mut pages, first, count, protect);
        }
        if commit {
            let range = &pages[first..first + count];
            if !range.iter().all(|p| p.state != State::Free) || !same_region(range) {
                return Err(Error::Conflict);
            }
            self.commit(mem, &mut pages, first, count, protect);
        }
        Ok((self.address(first), count as u32 * self.page_size))
    }

    /// Decommits the pages covering `address..address + size`, which must be
    /// in one region; they stay reserved.
    pub fn decommit(
        &self,
        mem: &GuestMemory,
        address: u32,
        size: u32,
    ) -> Result<(u32, u32), Error> {
        let mut pages = self.pages.lock().unwrap();
        let (first, count) = self.range(&pages, address, size)?;
        let range = &pages[first..first + count];
        if !range.iter().all(|p| p.state != State::Free) || !same_region(range) {
            return Err(Error::Conflict);
        }
        self.host_decommit(mem, first, count);
        for page in &mut pages[first..first + count] {
            page.state = State::Reserved;
            page.protect = 0;
        }
        Ok((self.address(first), count as u32 * self.page_size))
    }

    /// Sets the protection of the pages covering `address..address + size`,
    /// which must all be committed (they may span regions). Only recorded:
    /// the host does not enforce guest protection.
    pub fn protect(&self, address: u32, size: u32, protect: u32) -> Result<(), Error> {
        let mut pages = self.pages.lock().unwrap();
        let (first, count) = self.range(&pages, address, size)?;
        let range = &mut pages[first..first + count];
        if !range.iter().all(|p| p.state == State::Committed) {
            return Err(Error::Conflict);
        }
        for page in range {
            page.protect = protect;
        }
        Ok(())
    }

    /// Releases the region starting at `address`, which must be its first
    /// page. Returns the region's size.
    pub fn release(&self, mem: &GuestMemory, address: u32) -> Result<u32, Error> {
        let mut pages = self.pages.lock().unwrap();
        let (first, _) = self.range(&pages, address, 1)?;
        let head = pages[first];
        if head.state == State::Free
            || head.region as usize != first
            || address % self.page_size != 0
        {
            return Err(Error::InvalidRange);
        }
        let count = head.region_pages as usize;
        self.host_decommit(mem, first, count);
        pages[first..first + count].fill(Page::default());
        Ok(count as u32 * self.page_size)
    }

    /// Describes the pages from the one holding `address`.
    pub fn query(&self, address: u32) -> Result<Region, Error> {
        let pages = self.pages.lock().unwrap();
        let (first, _) = self.range(&pages, address, 1)?;
        let page = pages[first];
        let same = |p: &Page| {
            p.state == page.state
                && p.protect == page.protect
                && (page.state == State::Free || p.region == page.region)
        };
        let run = pages[first..].iter().take_while(|p| same(p)).count();
        let (allocation_base, allocation_protect) = match page.state {
            State::Free => (0, 0),
            _ => (self.address(page.region as usize), page.region_protect),
        };
        Ok(Region {
            base: self.address(first),
            allocation_base,
            allocation_protect,
            size: run as u32 * self.page_size,
            state: page.state,
            protect: page.protect,
        })
    }

    /// Bytes reserved (committed pages included) and committed, for memory
    /// statistics.
    pub fn usage(&self) -> (u64, u64) {
        let pages = self.pages.lock().unwrap();
        let count = |state| {
            pages.iter().filter(|p| p.state == state).count() as u64 * self.page_size as u64
        };
        (
            count(State::Reserved) + count(State::Committed),
            count(State::Committed),
        )
    }

    fn page_count(&self, size: u32) -> usize {
        (size as u64).div_ceil(self.page_size as u64) as usize
    }

    fn address(&self, page: usize) -> u32 {
        self.base + page as u32 * self.page_size
    }

    /// Page indices covering `address..address + size`, if in the heap.
    fn range(&self, pages: &[Page], address: u32, size: u32) -> Result<(usize, usize), Error> {
        let offset = address.checked_sub(self.base).ok_or(Error::InvalidRange)? as u64;
        let first = offset / self.page_size as u64;
        let end = (offset + size.max(1) as u64).div_ceil(self.page_size as u64);
        if end > pages.len() as u64 {
            return Err(Error::InvalidRange);
        }
        Ok((first as usize, (end - first) as usize))
    }

    fn reserve(&self, pages: &mut [Page], first: usize, count: usize, protect: u32) {
        for page in &mut pages[first..first + count] {
            *page = Page {
                state: State::Reserved,
                region: first as u32,
                region_pages: 0,
                region_protect: protect,
                protect: 0,
            };
        }
        pages[first].region_pages = count as u32;
    }

    fn commit(
        &self,
        mem: &GuestMemory,
        pages: &mut [Page],
        first: usize,
        count: usize,
        protect: u32,
    ) {
        let (address, size) = (self.address(first), count as u32 * self.page_size);
        let result = match self.backing {
            Backing::Virtual => mem.commit(address, size),
            Backing::Physical => mem.commit_physical(address, size),
        };
        if let Err(err) = result {
            // Out of host memory: nothing the guest can act on.
            panic!("{} heap: {err}", self.name);
        }
        for page in &mut pages[first..first + count] {
            page.state = State::Committed;
            page.protect = protect;
        }
    }

    fn host_decommit(&self, mem: &GuestMemory, first: usize, count: usize) {
        let (address, size) = (self.address(first), count as u32 * self.page_size);
        let result = match self.backing {
            Backing::Virtual => mem.decommit(address, size),
            Backing::Physical => mem.decommit_physical(address, size),
        };
        if let Err(err) = result {
            panic!("{} heap: {err}", self.name);
        }
    }
}

/// Guest page protection: read and write, no execute.
pub const PAGE_READWRITE: u32 = 0x04;

/// The first page of the lowest (or with `top_down` the highest) run of
/// `count` free pages starting at a multiple of `step` pages. Each check
/// that hits a used page skips past it, so the search is linear.
fn find_free(pages: &[Page], count: usize, step: usize, top_down: bool) -> Option<usize> {
    let used = |p: &Page| p.state != State::Free;
    if top_down {
        let mut start = (pages.len() - count) / step * step;
        loop {
            match pages[start..start + count].iter().position(used) {
                None => return Some(start),
                // A fit must end at or before the used page.
                Some(at) => start = (start + at).checked_sub(count)? / step * step,
            }
        }
    } else {
        let mut start = 0;
        while start + count <= pages.len() {
            match pages[start..start + count].iter().rposition(used) {
                None => return Some(start),
                Some(at) => start = (start + at + 1).next_multiple_of(step),
            }
        }
        None
    }
}

fn same_region(pages: &[Page]) -> bool {
    pages.iter().all(|p| p.region == pages[0].region)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u32 = 0x1000;
    const BASE: u32 = 0x1000_0000;
    const RW: u32 = PAGE_READWRITE;

    fn heap() -> (GuestMemory, Heap) {
        (
            GuestMemory::reserve().unwrap(),
            Heap::new("test", BASE, 16 * PAGE, PAGE),
        )
    }

    #[test]
    fn allocates_first_fit_in_whole_pages() {
        let (mem, heap) = heap();
        let a = heap.alloc(&mem, 1, 0).unwrap();
        let b = heap.alloc(&mem, PAGE + 1, 0).unwrap();
        let c = heap.alloc(&mem, PAGE, 0).unwrap();
        assert_eq!((a, b, c), (BASE, BASE + PAGE, BASE + 3 * PAGE));

        heap.release(&mem, b).unwrap();
        // The gap b left takes a block that fits; a larger one goes after c.
        assert_eq!(heap.alloc(&mem, 3 * PAGE, 0).unwrap(), BASE + 4 * PAGE);
        assert_eq!(heap.alloc(&mem, 2 * PAGE, 0).unwrap(), BASE + PAGE);
    }

    #[test]
    fn honours_alignment_and_top_down() {
        let (mem, heap) = heap();
        heap.alloc(&mem, PAGE, 0).unwrap();
        assert_eq!(heap.alloc(&mem, PAGE, 4 * PAGE).unwrap(), BASE + 4 * PAGE);
        let (top, size) = heap.allocate(&mem, PAGE, 0, true, true, RW).unwrap();
        assert_eq!((top, size), (BASE + 15 * PAGE, PAGE));
    }

    #[test]
    fn reserves_then_commits_and_decommits_parts() {
        let (mem, heap) = heap();
        let (region, size) = heap.allocate(&mem, 8 * PAGE, 0, false, false, RW).unwrap();
        assert_eq!(size, 8 * PAGE);
        assert_eq!(heap.query(region).unwrap().state, State::Reserved);

        // Commit pages 2-3, in the middle of the reservation.
        let (at, len) = heap
            .allocate_fixed(&mem, region + 2 * PAGE + 5, PAGE, false, true, RW)
            .unwrap();
        assert_eq!((at, len), (region + 2 * PAGE, 2 * PAGE));
        mem.store_u32(region + 3 * PAGE, 7);

        let info = heap.query(region + 2 * PAGE).unwrap();
        assert_eq!(info.state, State::Committed);
        assert_eq!(info.size, 2 * PAGE);
        assert_eq!(info.allocation_base, region);
        assert_eq!(heap.query(region).unwrap().size, 2 * PAGE);

        // Committing again keeps contents; decommitting and committing zeroes.
        heap.allocate_fixed(&mem, region + 3 * PAGE, PAGE, false, true, RW)
            .unwrap();
        assert_eq!(mem.load_u32(region + 3 * PAGE), 7);
        heap.decommit(&mem, region + 3 * PAGE, PAGE).unwrap();
        assert_eq!(
            heap.query(region + 3 * PAGE).unwrap().state,
            State::Reserved
        );
        heap.allocate_fixed(&mem, region + 3 * PAGE, PAGE, false, true, RW)
            .unwrap();
        assert_eq!(mem.load_u32(region + 3 * PAGE), 0);

        // Only from the region's start, and then it is all free.
        assert_eq!(heap.release(&mem, region + PAGE), Err(Error::InvalidRange));
        assert_eq!(heap.release(&mem, region), Ok(8 * PAGE));
        assert_eq!(heap.query(region).unwrap().state, State::Free);
        assert_eq!(heap.query(region).unwrap().size, 16 * PAGE);
    }

    #[test]
    fn fixed_reservations_need_free_pages_and_commits_reserved_ones() {
        let (mem, heap) = heap();
        heap.allocate_fixed(&mem, BASE + 4 * PAGE, 2 * PAGE, true, false, RW)
            .unwrap();
        assert_eq!(
            heap.allocate_fixed(&mem, BASE + 5 * PAGE, 2 * PAGE, true, false, RW),
            Err(Error::Conflict)
        );
        assert_eq!(
            heap.allocate_fixed(&mem, BASE + 6 * PAGE, PAGE, false, true, RW),
            Err(Error::Conflict)
        );
        // Reserve-and-commit over its own reservation is a commit.
        heap.allocate_fixed(&mem, BASE + 4 * PAGE, 2 * PAGE, true, true, RW)
            .unwrap();
        assert_eq!(heap.query(BASE + 4 * PAGE).unwrap().state, State::Committed);
        assert_eq!(
            heap.allocate_fixed(&mem, BASE - PAGE, PAGE, true, false, RW),
            Err(Error::InvalidRange)
        );
    }

    #[test]
    fn protects_only_committed_pages() {
        let (mem, heap) = heap();
        let (region, _) = heap.allocate(&mem, 4 * PAGE, 0, false, false, RW).unwrap();
        heap.allocate_fixed(&mem, region, 2 * PAGE, false, true, RW)
            .unwrap();
        const RW_WC: u32 = RW | 0x400;

        // Part of a reserved page is in the range: nothing changes.
        assert_eq!(
            heap.protect(region, 2 * PAGE + 1, RW_WC),
            Err(Error::Conflict)
        );
        assert_eq!(heap.query(region).unwrap().protect, RW);

        heap.protect(region + PAGE, 1, RW_WC).unwrap();
        assert_eq!(heap.query(region).unwrap().size, PAGE);
        let info = heap.query(region + PAGE).unwrap();
        assert_eq!((info.protect, info.allocation_protect), (RW_WC, RW));
    }

    #[test]
    fn allocates_inside_a_range() {
        let (mem, heap) = heap();
        // Pages 4-9 lie inside the range; page 3 only partly.
        let (low, high) = (BASE + 3 * PAGE + 1, BASE + 10 * PAGE - 1);
        let alloc = |size, align, top_down| {
            heap.allocate_in(&mem, size, align, low, high, true, top_down, RW)
                .map(|(address, _)| address)
        };
        assert_eq!(alloc(PAGE, 0, false), Ok(BASE + 4 * PAGE));
        assert_eq!(alloc(2 * PAGE, 0, true), Ok(BASE + 8 * PAGE));
        assert_eq!(alloc(PAGE, 8 * PAGE, false), Err(Error::NoSpace));
        assert_eq!(alloc(4 * PAGE, 0, false), Err(Error::NoSpace));
        assert_eq!(alloc(3 * PAGE, 0, false), Ok(BASE + 5 * PAGE));
        assert_eq!(
            heap.allocate_in(&mem, PAGE, 0, high, low, true, false, RW),
            Err(Error::NoSpace)
        );
    }

    #[test]
    fn physical_heaps_commit_every_view() {
        let mem = GuestMemory::reserve().unwrap();
        let heap = Heap::physical("test physical", 16 * PAGE, PAGE);
        let (address, _) = heap.allocate(&mem, 2 * PAGE, 0, true, true, RW).unwrap();
        assert_eq!(address, 14 * PAGE);
        for view in crate::layout::PHYSICAL_VIEWS {
            let second = crate::layout::view_address(view, address + PAGE).unwrap();
            mem.store_u32(second, view);
            assert_eq!(
                mem.load_u32(crate::layout::PHYSICAL_VIEW_64K + address + PAGE),
                view
            );
        }
        heap.release(&mem, address).unwrap();
        heap.allocate_fixed(&mem, address, PAGE, true, true, RW)
            .unwrap();
        heap.allocate_fixed(&mem, address + PAGE, PAGE, true, true, RW)
            .unwrap();
        assert_eq!(
            mem.load_u32(
                crate::layout::view_address(crate::layout::PHYSICAL_VIEW_4K, address + PAGE)
                    .unwrap()
            ),
            0
        );
    }

    #[test]
    fn fails_when_full() {
        let (mem, heap) = heap();
        heap.alloc(&mem, 16 * PAGE, 0).unwrap();
        assert_eq!(
            heap.alloc(&mem, 1, 0).unwrap_err().kind(),
            io::ErrorKind::OutOfMemory
        );
        assert_eq!(heap.release(&mem, BASE + PAGE), Err(Error::InvalidRange));
    }
}
