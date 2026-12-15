//! Guest memory: the Xbox 360's 32-bit address space, as one block of host
//! address space. Guest address `a` is host address `base + a`, which is how
//! the recompiled code reaches memory (`base + u32` in every load and store).
//!
//! The block is only reserved: nothing in it can be read or written, and it
//! takes no RAM or commit charge, until parts of it are committed. Stray guest
//! accesses therefore fault at the bad address instead of reading zeros.

use std::io;
use std::ptr::NonNull;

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
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        // SAFETY: base is the start of a reservation of this size, made by
        // reserve() and released only here.
        unsafe { sys::release(self.base, GUEST_MEMORY_SIZE) };
    }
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
    /// `base` and `size` must be exactly a reservation made by `reserve`.
    pub unsafe fn release(base: NonNull<u8>, size: usize) {
        // SAFETY: as the caller promises.
        let result = unsafe { libc::munmap(base.as_ptr().cast(), size) };
        debug_assert_eq!(result, 0, "munmap: {}", io::Error::last_os_error());
    }
}

#[cfg(windows)]
mod sys {
    use std::io;
    use std::ptr::{self, NonNull};
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
    };

    pub fn reserve(size: usize) -> io::Result<NonNull<u8>> {
        // MEM_RESERVE without MEM_COMMIT: address space only, no commit charge.
        // SAFETY: a new reservation, at an address the system picks.
        let ptr = unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE, PAGE_NOACCESS) };
        NonNull::new(ptr.cast()).ok_or_else(io::Error::last_os_error)
    }

    /// # Safety
    /// `base` must be the start of a reservation made by `reserve`.
    pub unsafe fn release(base: NonNull<u8>, _size: usize) {
        // MEM_RELEASE frees the whole reservation and requires size 0.
        // SAFETY: as the caller promises.
        let result = unsafe { VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE) };
        debug_assert_ne!(result, 0, "VirtualFree: {}", io::Error::last_os_error());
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
}
