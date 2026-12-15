//! Guest memory: the Xbox 360's 32-bit address space, as one block of host
//! address space. Guest address `a` is host address `base + a`, which is how
//! the recompiled code reaches memory (`base + u32` in every load and store).
//!
//! The block is only reserved: nothing in it can be read or written, and it
//! takes no RAM or commit charge, until parts of it are committed. Stray guest
//! accesses therefore fault at the bad address instead of reading zeros.

use std::io;
use std::ptr::{self, NonNull};
use std::sync::atomic::AtomicU32;

#[cfg(not(target_pointer_width = "64"))]
compile_error!("guest memory needs a 64-bit host: it is 4 GiB of address space");

/// Size of the guest address space: all of 32 bits. Matches XenonRecomp's
/// `PPC_MEMORY_SIZE`.
pub const GUEST_MEMORY_SIZE: usize = 0x1_0000_0000;

/// The reserved 4 GiB block. Released when dropped.
pub struct GuestMemory {
    base: NonNull<u8>,
}

// Only a pointer to the block: every guest thread uses the same memory, and
// keeping accesses to it ordered is the guest's job, as on the console.
unsafe impl Send for GuestMemory {}
unsafe impl Sync for GuestMemory {}

impl GuestMemory {
    /// Reserves the address space, with no access, anywhere the host has room.
    pub fn reserve() -> io::Result<GuestMemory> {
        let base = sys::reserve(GUEST_MEMORY_SIZE)?;
        // The generated code assumes base is 32-byte aligned; every
        // reservation is at least page aligned.
        debug_assert_eq!(base.as_ptr() as usize % 0x1000, 0);
        Ok(GuestMemory { base })
    }

    /// Host address of guest address 0: the `base` the recompiled code takes.
    ///
    /// Never make a `&[u8]` or `&mut [u8]` over guest memory: the guest code
    /// writes to it through this pointer at any time.
    pub fn base(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    /// Makes guest addresses `address..address + size` readable and writable,
    /// rounded out to whole host pages. Newly committed memory reads as zero;
    /// memory already committed keeps its contents.
    pub fn commit(&self, address: u32, size: u32) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let page = sys::page_size();
        let start = address as usize & !(page - 1);
        let end = (address as usize + size as usize).next_multiple_of(page);
        if end > GUEST_MEMORY_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("guest range {address:#010X}+{size:#X} runs past the end of guest memory"),
            ));
        }
        // SAFETY: start..end is inside the reservation (checked above), and
        // committing only changes access; it never moves or frees memory.
        unsafe { sys::commit(self.base.as_ptr().add(start), end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("committing guest range {address:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Makes guest addresses `address..address + size` inaccessible again
    /// and gives their memory back to the host; committing them later gives
    /// zeroed memory. Rounded in to whole host pages: only pages entirely
    /// inside the range are decommitted.
    pub fn decommit(&self, address: u32, size: u32) -> io::Result<()> {
        let page = sys::page_size();
        let start = (address as usize).next_multiple_of(page);
        let end = (address as usize + size as usize) & !(page - 1);
        if end <= start {
            return Ok(());
        }
        // SAFETY: start..end is inside the reservation (it is inside a u32
        // range), page aligned, and only loses access; no host reference into
        // guest memory exists (see `base`).
        unsafe { sys::decommit(self.base.as_ptr().add(start), end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("decommitting guest range {address:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Host pointer to guest address `address`.
    pub fn host(&self, address: u32) -> *mut u8 {
        // SAFETY: every u32 offset is inside the 4 GiB reservation.
        unsafe { self.base.as_ptr().add(address as usize) }
    }

    // Accessors for the runtime's own reads and writes of guest memory.
    //
    // They are safe to call although guest threads may access the same bytes
    // at the same time: guest memory is never Rust-owned data (no reference to
    // it exists), so a concurrent access only gives the bytes of one side or
    // the other, as on the console, where keeping accesses ordered is the
    // guest's job. Access to uncommitted memory faults and stops the program,
    // which is the point of committing guest memory piecemeal. Guest data is
    // big-endian; the multi-byte accessors convert.

    /// Copies guest memory at `address` into `out`.
    pub fn read_bytes(&self, address: u32, out: &mut [u8]) {
        check_range(address, out.len());
        // SAFETY: in bounds (checked), and never overlapping Rust memory.
        unsafe { ptr::copy_nonoverlapping(self.host(address), out.as_mut_ptr(), out.len()) };
    }

    /// Copies `data` into guest memory at `address`.
    pub fn write_bytes(&self, address: u32, data: &[u8]) {
        check_range(address, data.len());
        // SAFETY: as for read_bytes.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), self.host(address), data.len()) };
    }

    /// Sets `len` bytes of guest memory at `address` to `byte`.
    pub fn fill(&self, address: u32, len: u32, byte: u8) {
        check_range(address, len as usize);
        // SAFETY: as for read_bytes.
        unsafe { ptr::write_bytes(self.host(address), byte, len as usize) };
    }

    #[allow(
        dead_code,
        reason = "the accessors come as a set; nothing reads a byte yet"
    )]
    pub fn load_u8(&self, address: u32) -> u8 {
        u8::from_be_bytes(self.load(address))
    }

    pub fn load_u16(&self, address: u32) -> u16 {
        u16::from_be_bytes(self.load(address))
    }

    pub fn load_u32(&self, address: u32) -> u32 {
        u32::from_be_bytes(self.load(address))
    }

    pub fn load_u64(&self, address: u32) -> u64 {
        u64::from_be_bytes(self.load(address))
    }

    pub fn store_u8(&self, address: u32, value: u8) {
        self.store(address, value.to_be_bytes());
    }

    pub fn store_u16(&self, address: u32, value: u16) {
        self.store(address, value.to_be_bytes());
    }

    pub fn store_u32(&self, address: u32, value: u32) {
        self.store(address, value.to_be_bytes());
    }

    pub fn store_u64(&self, address: u32, value: u64) {
        self.store(address, value.to_be_bytes());
    }

    /// The word at `address` as an atomic, for the runtime's side of guest
    /// synchronisation: the recompiled code's lwarx/stwcx. pairs are host
    /// atomics on the same bytes. The value is big-endian like all guest
    /// data, so convert with `u32::from_be` and `to_be`. Panics if `address`
    /// is not 4-byte aligned.
    pub fn atomic_u32(&self, address: u32) -> &AtomicU32 {
        check_range(address, 4);
        assert!(
            address % 4 == 0,
            "atomic access to unaligned guest address {address:#010X}"
        );
        // SAFETY: in bounds and aligned; an AtomicU32 only ever accesses the
        // word atomically, which is what sharing it with guest code needs.
        // The reservation outlives &self.
        unsafe { AtomicU32::from_ptr(self.host(address).cast()) }
    }

    fn load<const N: usize>(&self, address: u32) -> [u8; N] {
        check_range(address, N);
        // SAFETY: as for read_bytes; guest data need not be aligned.
        unsafe { ptr::read_unaligned(self.host(address).cast()) }
    }

    fn store<const N: usize>(&self, address: u32, bytes: [u8; N]) {
        check_range(address, N);
        // SAFETY: as for read_bytes.
        unsafe { ptr::write_unaligned(self.host(address).cast(), bytes) };
    }
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        // SAFETY: base is the start of a reservation of this size, made by
        // reserve() and released only here.
        unsafe { sys::release(self.base, GUEST_MEMORY_SIZE) };
    }
}

/// Panics if `address..address + len` is not all inside guest memory.
fn check_range(address: u32, len: usize) {
    assert!(
        address as usize + len <= GUEST_MEMORY_SIZE,
        "guest range {address:#010X}+{len:#X} runs past the end of guest memory"
    );
}

#[cfg(unix)]
mod sys {
    use std::io;
    use std::ptr::{self, NonNull};

    pub fn reserve(size: usize) -> io::Result<NonNull<u8>> {
        // PROT_NONE + MAP_NORESERVE: address space only, no swap accounted.
        // SAFETY: a new anonymous mapping, at an address the kernel picks.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(NonNull::new(ptr.cast()).expect("mmap does not return null on success"))
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside a reservation.
    pub unsafe fn commit(ptr: *mut u8, size: usize) -> io::Result<()> {
        // The mapping is MAP_NORESERVE, so pages take memory only once
        // touched, and arrive zeroed.
        // SAFETY: as the caller promises.
        let result =
            unsafe { libc::mprotect(ptr.cast(), size, libc::PROT_READ | libc::PROT_WRITE) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside a reservation.
    pub unsafe fn decommit(ptr: *mut u8, size: usize) -> io::Result<()> {
        // A fresh reserved mapping over the range drops its pages, which come
        // back zeroed if committed again.
        // SAFETY: as the caller promises; MAP_FIXED replaces only that range.
        let result = unsafe {
            libc::mmap(
                ptr.cast(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if result == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// # Safety
    /// `base` and `size` must be exactly a reservation made by `reserve`.
    pub unsafe fn release(base: NonNull<u8>, size: usize) {
        // SAFETY: as the caller promises.
        let result = unsafe { libc::munmap(base.as_ptr().cast(), size) };
        debug_assert_eq!(result, 0, "munmap: {}", io::Error::last_os_error());
    }

    pub fn page_size() -> usize {
        // SAFETY: sysconf has no preconditions.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(size).expect("sysconf(_SC_PAGESIZE) failed")
    }
}

#[cfg(windows)]
mod sys {
    use std::io;
    use std::ptr::{self, NonNull};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    pub fn reserve(size: usize) -> io::Result<NonNull<u8>> {
        // MEM_RESERVE without MEM_COMMIT: address space only, no commit charge.
        // SAFETY: a new reservation, at an address the system picks.
        let ptr = unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE, PAGE_NOACCESS) };
        NonNull::new(ptr.cast()).ok_or_else(io::Error::last_os_error)
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside a reservation.
    pub unsafe fn commit(ptr: *mut u8, size: usize) -> io::Result<()> {
        // Committed pages arrive zeroed; committing again keeps contents.
        // SAFETY: as the caller promises.
        let result = unsafe { VirtualAlloc(ptr.cast(), size, MEM_COMMIT, PAGE_READWRITE) };
        if result.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside a reservation.
    pub unsafe fn decommit(ptr: *mut u8, size: usize) -> io::Result<()> {
        // The pages go back to reserved; committing them again zeroes them.
        // SAFETY: as the caller promises.
        let result = unsafe { VirtualFree(ptr.cast(), size, MEM_DECOMMIT) };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// # Safety
    /// `base` must be the start of a reservation made by `reserve`.
    pub unsafe fn release(base: NonNull<u8>, _size: usize) {
        // MEM_RELEASE frees the whole reservation and requires size 0.
        // SAFETY: as the caller promises.
        let result = unsafe { VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE) };
        debug_assert_ne!(result, 0, "VirtualFree: {}", io::Error::last_os_error());
    }

    pub fn page_size() -> usize {
        // SAFETY: GetSystemInfo fills in the struct and cannot fail.
        let info = unsafe {
            let mut info: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut info);
            info
        };
        info.dwPageSize as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_aligned_block() {
        let memory = GuestMemory::reserve().expect("reserve guest memory");
        assert_eq!(memory.base() as usize % 0x1000, 0);
    }

    #[test]
    fn committed_memory_reads_zero_and_holds_writes() {
        let memory = GuestMemory::reserve().unwrap();
        memory.commit(0x8000_0000, 0x2000).unwrap();
        assert_eq!(memory.load_u32(0x8000_1000), 0);
        memory.write_bytes(0x8000_1FFC, &[0x12, 0x34, 0x56, 0x78]);
        assert_eq!(memory.load_u32(0x8000_1FFC), 0x1234_5678);
        memory.store_u16(0x8000_1FFD, 0xABCD);
        assert_eq!(memory.load_u32(0x8000_1FFC), 0x12AB_CD78);
    }

    #[test]
    fn commit_rounds_out_to_whole_pages() {
        let memory = GuestMemory::reserve().unwrap();
        let page = sys::page_size() as u32;
        memory.commit(0x4000_0001, 1).unwrap();
        // The whole page holding 0x4000_0001 is committed.
        memory.store_u8(0x4000_0000, 1);
        memory.store_u8(0x4000_0000 + page - 1, 2);
    }

    #[test]
    fn commit_keeps_existing_contents() {
        let memory = GuestMemory::reserve().unwrap();
        memory.commit(0x1_0000, 0x1000).unwrap();
        memory.write_bytes(0x1_0000, &[0xAB]);
        memory.commit(0x1_0000, 0x1000).unwrap();
        let mut byte = [0];
        memory.read_bytes(0x1_0000, &mut byte);
        assert_eq!(byte, [0xAB]);
    }

    #[test]
    fn commit_rejects_ranges_past_the_end() {
        let memory = GuestMemory::reserve().unwrap();
        assert!(memory.commit(0xFFFF_F000, 0x2000).is_err());
        memory.commit(0xFFFF_F000, 0x1000).unwrap();
    }

    #[test]
    fn decommitted_memory_comes_back_zeroed() {
        let memory = GuestMemory::reserve().unwrap();
        let page = sys::page_size() as u32;
        memory.commit(0x2_0000, 2 * page).unwrap();
        memory.fill(0x2_0000, 2 * page, 0xCD);
        // Only whole pages inside the range go: here, the first one.
        memory.decommit(0x2_0000, page + 1).unwrap();
        memory.commit(0x2_0000, page).unwrap();
        assert_eq!(memory.load_u8(0x2_0000), 0);
        assert_eq!(memory.load_u8(0x2_0000 + page), 0xCD);
    }
}
