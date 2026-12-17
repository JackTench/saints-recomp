//! Guest memory: the Xbox 360's 32-bit address space, as one block of host
//! address space. Guest address `a` is host address `base + a`, except in the
//! 0xE0000000 view, which is one page further on (`crate::layout::host_offset`);
//! the recompiled code reaches memory the same way (`PPC_HOST`).
//!
//! The block is only reserved: nothing in it can be read or written, and it
//! takes no RAM, until parts of it are committed. Stray guest accesses
//! therefore fault at the bad address instead of reading zeros.
//!
//! Below the physical memory views (crate::layout) the block is plain
//! address space, committed with [`GuestMemory::commit`]. The views are three
//! mappings of one 512 MiB block of host memory, so a write through one is
//! seen through the others; they are committed by physical address, in all
//! three at once, with [`GuestMemory::commit_physical`].

use std::io;
use std::ptr;
use std::sync::atomic::AtomicU32;

use crate::layout::{
    HOST_TAIL_SIZE, PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEW_4K, PHYSICAL_VIEW_64K, PHYSICAL_VIEWS,
    host_offset,
};

#[cfg(not(target_pointer_width = "64"))]
compile_error!("guest memory needs a 64-bit host: it is 4 GiB of address space");

/// Size of the guest address space: all of 32 bits. Matches XenonRecomp's
/// `PPC_MEMORY_SIZE`.
pub const GUEST_MEMORY_SIZE: usize = 0x1_0000_0000;

/// Size of the host block: the guest address space and the tail the top of
/// the 0xE0000000 view reaches into.
const HOST_BLOCK_SIZE: usize = GUEST_MEMORY_SIZE + HOST_TAIL_SIZE;

/// The reserved 4 GiB block, with the physical memory mapped into its views.
/// Released when dropped.
pub struct GuestMemory {
    reservation: sys::Reservation,
}

// Only a pointer to the block: every guest thread uses the same memory, and
// keeping accesses to it ordered is the guest's job, as on the console.
unsafe impl Send for GuestMemory {}
unsafe impl Sync for GuestMemory {}

impl GuestMemory {
    /// Reserves the address space, with no access, anywhere the host has
    /// room, and maps the physical memory into its views.
    pub fn reserve() -> io::Result<GuestMemory> {
        let reservation = sys::reserve()?;
        // The generated code assumes base is 32-byte aligned; every
        // reservation is at least page aligned.
        debug_assert_eq!(reservation.base() as usize % 0x1000, 0);
        Ok(GuestMemory { reservation })
    }

    /// Host address of guest address 0: the `base` the recompiled code takes.
    ///
    /// Never make a `&[u8]` or `&mut [u8]` over guest memory: the guest code
    /// writes to it through this pointer at any time.
    pub fn base(&self) -> *mut u8 {
        self.reservation.base()
    }

    /// Makes guest addresses `address..address + size` readable and writable,
    /// rounded out to whole host pages. Newly committed memory reads as zero;
    /// memory already committed keeps its contents. The range must be below
    /// the physical memory views.
    pub fn commit(&self, address: u32, size: u32) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let (start, end) = host_pages(address, size, true);
        check_virtual(address, size, end)?;
        // SAFETY: start..end is page aligned and below the views (checked
        // above), and committing only changes access; it never moves or
        // frees memory.
        unsafe { self.reservation.commit(start, end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("committing guest range {address:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Makes guest addresses `address..address + size` inaccessible again
    /// and gives their memory back to the host; committing them later gives
    /// zeroed memory. Rounded in to whole host pages: only pages entirely
    /// inside the range are decommitted. The range must be below the
    /// physical memory views.
    pub fn decommit(&self, address: u32, size: u32) -> io::Result<()> {
        let (start, end) = host_pages(address, size, false);
        check_virtual(address, size, end)?;
        if end <= start {
            return Ok(());
        }
        // SAFETY: start..end is page aligned and below the views (checked
        // above), and only loses access; no host reference into guest memory
        // exists (see `base`).
        unsafe { self.reservation.decommit(start, end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("decommitting guest range {address:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Makes physical addresses `physical..physical + size` readable and
    /// writable in every view, rounded out to whole host pages. As with
    /// [`commit`](Self::commit), new memory reads as zero and committed
    /// memory keeps its contents.
    pub fn commit_physical(&self, physical: u32, size: u32) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let (start, end) = host_pages(physical, size, true);
        check_physical(physical, size, end)?;
        // SAFETY: start..end is page aligned and inside physical memory
        // (checked above); committing only changes access.
        unsafe { self.reservation.commit_physical(start, end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("committing physical range {physical:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Makes physical addresses `physical..physical + size` inaccessible in
    /// every view, and drops their contents: committing them later gives
    /// zeroed memory. Rounded in to whole host pages.
    pub fn decommit_physical(&self, physical: u32, size: u32) -> io::Result<()> {
        let (start, end) = host_pages(physical, size, false);
        check_physical(physical, size, end)?;
        if end <= start {
            return Ok(());
        }
        // SAFETY: start..end is page aligned and inside physical memory
        // (checked above), and only loses access; no host reference into
        // guest memory exists (see `base`).
        unsafe { self.reservation.decommit_physical(start, end - start) }.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("decommitting physical range {physical:#010X}+{size:#X}: {err}"),
            )
        })
    }

    /// Host pointer to guest address `address`.
    pub fn host(&self, address: u32) -> *mut u8 {
        // SAFETY: every u32's host offset is inside the reservation.
        unsafe { self.base().add(host_offset(address)) }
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

    // The scalar accessors are volatile. The physical views map the same
    // memory at different offsets of one reservation, so without that the
    // compiler, seeing two different offsets, may take a store through one
    // view as unable to change a load through another, and reuse a value it
    // already had (as it did at opt-level 1). Guest threads change memory
    // behind the runtime's back too. A byte array has alignment 1, so guest
    // data need not be aligned.

    fn load<const N: usize>(&self, address: u32) -> [u8; N] {
        check_range(address, N);
        // SAFETY: as for read_bytes; [u8; N] needs no alignment.
        unsafe { ptr::read_volatile(self.host(address).cast()) }
    }

    fn store<const N: usize>(&self, address: u32, bytes: [u8; N]) {
        check_range(address, N);
        // SAFETY: as for read_bytes; [u8; N] needs no alignment.
        unsafe { ptr::write_volatile(self.host(address).cast(), bytes) };
    }
}

/// The host pages covering `address..address + size`, as offsets: rounded
/// out to whole pages if `out`, else in to the pages entirely inside it.
fn host_pages(address: u32, size: u32, out: bool) -> (usize, usize) {
    let page = sys::page_size();
    let (start, end) = (address as usize, address as usize + size as usize);
    if out {
        (start & !(page - 1), end.next_multiple_of(page))
    } else {
        (start.next_multiple_of(page), end & !(page - 1))
    }
}

/// Fails unless a guest range ending at `end` is below the physical views.
fn check_virtual(address: u32, size: u32, end: usize) -> io::Result<()> {
    if end > PHYSICAL_VIEW_64K as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "guest range {address:#010X}+{size:#X} reaches the physical memory views \
                 ({PHYSICAL_VIEW_64K:#010X} on), which are committed by physical address"
            ),
        ));
    }
    Ok(())
}

/// Fails unless a physical range ending at `end` is inside physical memory.
fn check_physical(physical: u32, size: u32, end: usize) -> io::Result<()> {
    if end > PHYSICAL_MEMORY_SIZE as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "physical range {physical:#010X}+{size:#X} runs past the end of physical memory"
            ),
        ));
    }
    Ok(())
}

/// Panics if `address..address + len` is not all inside guest memory, or
/// runs from below the 0xE0000000 view into it, which is not contiguous in
/// host memory.
fn check_range(address: u32, len: usize) {
    let end = address as usize + len;
    assert!(
        end <= GUEST_MEMORY_SIZE,
        "guest range {address:#010X}+{len:#X} runs past the end of guest memory"
    );
    assert!(
        address >= PHYSICAL_VIEW_4K || end <= PHYSICAL_VIEW_4K as usize,
        "guest range {address:#010X}+{len:#X} runs into the 0xE0000000 view"
    );
}

#[cfg(unix)]
mod sys {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::ptr::{self, NonNull};

    use super::{HOST_BLOCK_SIZE, PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEWS};

    /// The reserved block, and the shared memory object the physical views
    /// map. Unmapped (and the object closed) when dropped.
    pub struct Reservation {
        base: NonNull<u8>,
        physical: Option<OwnedFd>,
    }

    pub fn reserve() -> io::Result<Reservation> {
        // PROT_NONE + MAP_NORESERVE: address space only, no swap accounted.
        // SAFETY: a new anonymous mapping, at an address the kernel picks.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                HOST_BLOCK_SIZE,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut reservation = Reservation {
            base: NonNull::new(ptr.cast()).expect("mmap does not return null on success"),
            physical: None,
        };

        // From here on, dropping the reservation on an error unmaps it all.
        let physical = physical_memory_object()?;
        for view in PHYSICAL_VIEWS {
            // Shared, so every view is the same memory; inaccessible until
            // committed, like the rest of the block.
            // SAFETY: MAP_FIXED over part of our own reservation, which
            // nothing uses yet.
            let result = unsafe {
                libc::mmap(
                    reservation.at(view as usize).cast(),
                    PHYSICAL_MEMORY_SIZE as usize,
                    libc::PROT_NONE,
                    libc::MAP_SHARED | libc::MAP_FIXED,
                    physical.as_raw_fd(),
                    0,
                )
            };
            if result == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
        }
        reservation.physical = Some(physical);
        Ok(reservation)
    }

    /// A shared memory object the size of physical memory, sparse: its pages
    /// take memory only once touched, and arrive zeroed.
    fn physical_memory_object() -> io::Result<OwnedFd> {
        #[cfg(target_os = "linux")]
        // SAFETY: a new anonymous file; the name is only for /proc.
        let fd = unsafe {
            libc::memfd_create(c"saints-recomp physical memory".as_ptr(), libc::MFD_CLOEXEC)
        };
        #[cfg(not(target_os = "linux"))]
        let fd = {
            // A named object, unlinked at once so nothing else can open it.
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let name = std::ffi::CString::new(format!(
                "/saints-recomp-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
            .unwrap();
            // SAFETY: a valid C string; O_EXCL never opens an existing object.
            let fd = unsafe {
                libc::shm_open(
                    name.as_ptr(),
                    libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                    0o600,
                )
            };
            if fd >= 0 {
                // SAFETY: as above.
                unsafe { libc::shm_unlink(name.as_ptr()) };
            }
            fd
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: a valid descriptor.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), PHYSICAL_MEMORY_SIZE as libc::off_t) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }

    impl Reservation {
        pub fn base(&self) -> *mut u8 {
            self.base.as_ptr()
        }

        fn at(&self, offset: usize) -> *mut u8 {
            // SAFETY: callers pass offsets inside the reservation.
            unsafe { self.base.as_ptr().add(offset) }
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and below the views.
        pub unsafe fn commit(&self, offset: usize, size: usize) -> io::Result<()> {
            // The mapping is MAP_NORESERVE, so pages take memory only once
            // touched, and arrive zeroed.
            // SAFETY: as the caller promises.
            unsafe { protect(self.at(offset), size, true) }
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and below the views.
        pub unsafe fn decommit(&self, offset: usize, size: usize) -> io::Result<()> {
            // A fresh reserved mapping over the range drops its pages, which
            // come back zeroed if committed again.
            // SAFETY: as the caller promises; MAP_FIXED replaces only that
            // range, which is not part of a view.
            let result = unsafe {
                libc::mmap(
                    self.at(offset).cast(),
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
        /// `offset..offset + size` must be page aligned and inside physical
        /// memory.
        pub unsafe fn commit_physical(&self, offset: usize, size: usize) -> io::Result<()> {
            for view in PHYSICAL_VIEWS {
                // SAFETY: as the caller promises, inside each view.
                unsafe { protect(self.at(view as usize + offset), size, true)? };
            }
            Ok(())
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and inside physical
        /// memory.
        pub unsafe fn decommit_physical(&self, offset: usize, size: usize) -> io::Result<()> {
            for view in PHYSICAL_VIEWS {
                // SAFETY: as the caller promises, inside each view.
                unsafe { protect(self.at(view as usize + offset), size, false)? };
            }
            let fd = self.physical.as_ref().expect("mapped").as_raw_fd();
            #[cfg(target_os = "linux")]
            {
                // Punching a hole frees the pages; they read zero after.
                // SAFETY: a valid descriptor; the range is inside the file.
                let result = unsafe {
                    libc::fallocate(
                        fd,
                        libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                        offset as libc::off_t,
                        size as libc::off_t,
                    )
                };
                if result != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                // No hole punching in shared memory here: zero the pages
                // through a temporary mapping of them instead.
                // SAFETY: a new mapping of part of our own object, unmapped
                // before returning.
                unsafe {
                    let ptr = libc::mmap(
                        ptr::null_mut(),
                        size,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        offset as libc::off_t,
                    );
                    if ptr == libc::MAP_FAILED {
                        return Err(io::Error::last_os_error());
                    }
                    ptr::write_bytes(ptr.cast::<u8>(), 0, size);
                    libc::munmap(ptr, size);
                }
            }
            Ok(())
        }
    }

    impl Drop for Reservation {
        fn drop(&mut self) {
            // Unmaps the views too; the memory object closes after.
            // SAFETY: the whole block is our own mapping, and nothing refers
            // into it once guest memory is dropped.
            let result = unsafe { libc::munmap(self.base.as_ptr().cast(), HOST_BLOCK_SIZE) };
            debug_assert_eq!(result, 0, "munmap: {}", io::Error::last_os_error());
        }
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside the reservation.
    unsafe fn protect(ptr: *mut u8, size: usize, accessible: bool) -> io::Result<()> {
        let prot = if accessible {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_NONE
        };
        // SAFETY: as the caller promises.
        if unsafe { libc::mprotect(ptr.cast(), size, prot) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MEM_COMMIT, MEM_DECOMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE,
        MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile3, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, UnmapViewOfFile,
        VirtualAlloc, VirtualAlloc2, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    use super::{
        GUEST_MEMORY_SIZE, HOST_BLOCK_SIZE, PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEW_64K, PHYSICAL_VIEWS,
    };

    /// The reserved block, and the section the physical views map. The block
    /// starts as one placeholder, split into the part below the views (a
    /// plain reservation), one placeholder per view, each replaced by a view
    /// of the section, and the tail after them, left a placeholder (never
    /// accessible). Released (and the section closed) when dropped.
    pub struct Reservation {
        base: NonNull<u8>,
        section: HANDLE,
        /// Whether each view is mapped yet.
        mapped: [bool; 3],
    }

    pub fn reserve() -> io::Result<Reservation> {
        // A placeholder: address space only, which views can replace.
        // SAFETY: a new reservation in this process (a null process handle),
        // at an address the system picks.
        let ptr = unsafe {
            VirtualAlloc2(
                ptr::null_mut(),
                ptr::null(),
                HOST_BLOCK_SIZE,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                ptr::null_mut(),
                0,
            )
        };
        let mut reservation = Reservation {
            base: NonNull::new(ptr.cast()).ok_or_else(io::Error::last_os_error)?,
            section: ptr::null_mut(),
            mapped: [false; 3],
        };

        // From here on, dropping the reservation on an error releases it.
        // Split off each view; the tail is what remains after the last.
        for view in PHYSICAL_VIEWS {
            // SAFETY: part of our own placeholder.
            let result = unsafe {
                VirtualFree(
                    reservation.at(view as usize).cast(),
                    PHYSICAL_MEMORY_SIZE as usize,
                    MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
                )
            };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // The part below the views becomes an ordinary reservation, which
        // VirtualAlloc can commit.
        // SAFETY: exactly the first placeholder, which nothing uses yet.
        let low = unsafe {
            VirtualAlloc2(
                ptr::null_mut(),
                reservation.base().cast(),
                PHYSICAL_VIEW_64K as usize,
                MEM_RESERVE | MEM_REPLACE_PLACEHOLDER,
                PAGE_NOACCESS,
                ptr::null_mut(),
                0,
            )
        };
        if low.is_null() {
            return Err(io::Error::last_os_error());
        }

        // Backed by the paging file, committed in full (charged, but taking
        // RAM only once touched), and zeroed.
        // SAFETY: no file, no attributes, no name.
        reservation.section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                0,
                PHYSICAL_MEMORY_SIZE,
                ptr::null(),
            )
        };
        if reservation.section.is_null() {
            return Err(io::Error::last_os_error());
        }
        for (i, view) in PHYSICAL_VIEWS.into_iter().enumerate() {
            let at = reservation.at(view as usize);
            // SAFETY: exactly one of our placeholders, replaced by a view of
            // the whole section.
            let mapped = unsafe {
                MapViewOfFile3(
                    reservation.section,
                    ptr::null_mut(),
                    at.cast(),
                    0,
                    PHYSICAL_MEMORY_SIZE as usize,
                    MEM_REPLACE_PLACEHOLDER,
                    PAGE_READWRITE,
                    ptr::null_mut(),
                    0,
                )
            };
            if mapped.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            reservation.mapped[i] = true;
            // Inaccessible until committed, like the rest of the block.
            // SAFETY: the view just mapped.
            unsafe { protect(at, PHYSICAL_MEMORY_SIZE as usize, false)? };
        }
        Ok(reservation)
    }

    impl Reservation {
        pub fn base(&self) -> *mut u8 {
            self.base.as_ptr()
        }

        fn at(&self, offset: usize) -> *mut u8 {
            // SAFETY: callers pass offsets inside the reservation.
            unsafe { self.base.as_ptr().add(offset) }
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and below the views.
        pub unsafe fn commit(&self, offset: usize, size: usize) -> io::Result<()> {
            // Committed pages arrive zeroed; committing again keeps contents.
            // SAFETY: as the caller promises.
            let result =
                unsafe { VirtualAlloc(self.at(offset).cast(), size, MEM_COMMIT, PAGE_READWRITE) };
            if result.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and below the views.
        pub unsafe fn decommit(&self, offset: usize, size: usize) -> io::Result<()> {
            // The pages go back to reserved; committing them again zeroes
            // them.
            // SAFETY: as the caller promises.
            let result = unsafe { VirtualFree(self.at(offset).cast(), size, MEM_DECOMMIT) };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and inside physical
        /// memory.
        pub unsafe fn commit_physical(&self, offset: usize, size: usize) -> io::Result<()> {
            for view in PHYSICAL_VIEWS {
                // SAFETY: as the caller promises, inside each view.
                unsafe { protect(self.at(view as usize + offset), size, true)? };
            }
            Ok(())
        }

        /// # Safety
        /// `offset..offset + size` must be page aligned and inside physical
        /// memory.
        pub unsafe fn decommit_physical(&self, offset: usize, size: usize) -> io::Result<()> {
            // A section's pages cannot be decommitted through a view: zero
            // them instead, so they read zero when committed again, then take
            // away access.
            let first = self.at(PHYSICAL_VIEWS[0] as usize + offset);
            // SAFETY: as the caller promises, inside the first view, which is
            // made accessible to be zeroed.
            unsafe {
                protect(first, size, true)?;
                ptr::write_bytes(first, 0, size);
            }
            for view in PHYSICAL_VIEWS {
                // SAFETY: as the caller promises, inside each view.
                unsafe { protect(self.at(view as usize + offset), size, false)? };
            }
            Ok(())
        }
    }

    impl Drop for Reservation {
        fn drop(&mut self) {
            // Errors are ignored: after a failed reserve() some parts may not
            // exist, and nothing can be done about it here anyway.
            // SAFETY: each part is our own, and nothing refers into the block
            // once guest memory is dropped.
            unsafe {
                for (view, mapped) in PHYSICAL_VIEWS.into_iter().zip(self.mapped) {
                    let at = self.at(view as usize).cast();
                    if mapped {
                        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: at });
                    } else {
                        VirtualFree(at, 0, MEM_RELEASE);
                    }
                }
                VirtualFree(self.base.as_ptr().cast(), 0, MEM_RELEASE);
                VirtualFree(self.at(GUEST_MEMORY_SIZE).cast(), 0, MEM_RELEASE);
                if !self.section.is_null() {
                    CloseHandle(self.section);
                }
            }
        }
    }

    /// # Safety
    /// `ptr..ptr + size` must be page aligned and inside one view.
    unsafe fn protect(ptr: *mut u8, size: usize, accessible: bool) -> io::Result<()> {
        let new = if accessible {
            PAGE_READWRITE
        } else {
            PAGE_NOACCESS
        };
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: as the caller promises.
        if unsafe { VirtualProtect(ptr.cast(), size, new, &mut old) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
    use crate::layout::{PHYSICAL_VIEW_16M, view_address};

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
    fn commit_stays_out_of_the_physical_views() {
        let memory = GuestMemory::reserve().unwrap();
        assert!(memory.commit(PHYSICAL_VIEW_64K - 0x1000, 0x2000).is_err());
        assert!(memory.decommit(PHYSICAL_VIEW_4K, 0x1000).is_err());
        memory.commit(PHYSICAL_VIEW_64K - 0x1000, 0x1000).unwrap();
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

    #[test]
    fn physical_memory_is_the_same_in_every_view() {
        let memory = GuestMemory::reserve().unwrap();
        memory.commit_physical(0x10_0000, 0x2000).unwrap();
        memory.store_u32(PHYSICAL_VIEW_64K + 0x10_1000, 0xDEAD_BEEF);
        assert_eq!(memory.load_u32(PHYSICAL_VIEW_16M + 0x10_1000), 0xDEAD_BEEF);
        // The 0xE0000000 view is one page further into physical memory.
        memory.store_u8(PHYSICAL_VIEW_4K + 0x10_0003, 0x11);
        assert_eq!(memory.load_u32(PHYSICAL_VIEW_64K + 0x10_1000), 0xDEAD_BE11);
        // Its second-to-last page is the last page of physical memory; its
        // last page is past the end, in the tail, never accessible.
        memory
            .commit_physical(PHYSICAL_MEMORY_SIZE - 0x1000, 0x1000)
            .unwrap();
        memory.store_u32(0xFFFF_EFFC, 7);
        assert_eq!(
            memory.load_u32(PHYSICAL_VIEW_64K + PHYSICAL_MEMORY_SIZE - 4),
            7
        );
    }

    #[test]
    fn decommitted_physical_memory_comes_back_zeroed_and_stays_in_range() {
        let memory = GuestMemory::reserve().unwrap();
        let page = sys::page_size() as u32;
        memory.commit_physical(0x4_0000, 2 * page).unwrap();
        memory.fill(PHYSICAL_VIEW_16M + 0x4_0000, 2 * page, 0xCD);
        memory.decommit_physical(0x4_0000, page + 1).unwrap();
        memory.commit_physical(0x4_0000, page).unwrap();
        for view in PHYSICAL_VIEWS {
            let first = view_address(view, 0x4_0000).unwrap();
            assert_eq!(memory.load_u8(first), 0);
            assert_eq!(memory.load_u8(first + page), 0xCD);
        }
        assert!(
            memory
                .commit_physical(PHYSICAL_MEMORY_SIZE - 0x1000, 0x2000)
                .is_err()
        );
    }
}
