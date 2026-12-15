//! The table the recompiled code uses for indirect calls.
//!
//! When guest code calls through a pointer (`bctrl`), the recompiled code
//! looks the target's host function up in guest memory, right after the image
//! (XenonRecomp's `PPC_LOOKUP_FUNC`): one 8-byte host pointer per 4-byte
//! guest instruction in the code range. The runtime fills it from the list of
//! recompiled functions; every other slot stays null.

use std::ffi::c_void;
use std::io;

use crate::layout::{FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE, PPC_CODE_BASE, PPC_CODE_SIZE};
use crate::memory::GuestMemory;

/// One entry of XenonRecomp's `PPCFuncMappings`.
#[repr(C)]
struct FuncMapping {
    guest: usize,
    /// A `PPCFunc*`: only ever stored for the recompiled code to call.
    host: *const c_void,
}

// From runtime/native/function_table.cpp.
unsafe extern "C" {
    fn saints_recomp_func_mappings() -> *const FuncMapping;
}

/// Every recompiled function, as (guest address, host function).
fn mappings() -> impl Iterator<Item = (usize, *const c_void)> {
    // SAFETY: a static array, alive for the whole program and never written.
    let mut entry = unsafe { saints_recomp_func_mappings() };
    std::iter::from_fn(move || {
        // SAFETY: the array ends with a null host pointer, and we stop there.
        let mapping = unsafe { &*entry };
        if mapping.host.is_null() {
            return None;
        }
        // SAFETY: not past the terminator, which is the array's last entry.
        entry = unsafe { entry.add(1) };
        Some((mapping.guest, mapping.host))
    })
}

/// Guest address of the table slot for the function at `guest`, or None if
/// no function can be there: outside the code range or not 4-byte aligned.
fn slot(guest: usize) -> Option<u32> {
    let offset = guest.checked_sub(PPC_CODE_BASE as usize)?;
    if offset >= PPC_CODE_SIZE as usize || offset % 4 != 0 {
        return None;
    }
    // In range: offset * 2 < FUNCTION_TABLE_SIZE, which fits in guest memory.
    Some(FUNCTION_TABLE_BASE + offset as u32 * 2)
}

/// Commits the table and points the slot of every recompiled function at its
/// host code. Returns how many functions it filled in.
///
/// Must run before any guest code, which reads the table without locking.
pub fn fill(memory: &GuestMemory) -> io::Result<usize> {
    memory.commit(FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE)?;

    let mut count = 0;
    for (guest, host) in mappings() {
        let slot = slot(guest).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "recompiled function at {guest:#X} is outside the code range \
                     {PPC_CODE_BASE:#010X}+{PPC_CODE_SIZE:#X}"
                ),
            )
        })?;
        // The recompiled code reads slots as host pointers: native byte order,
        // unlike guest data.
        // SAFETY: the slot is inside the table, committed above; no guest
        // threads run yet.
        unsafe { memory.write_bytes(slot, &(host as usize).to_ne_bytes()) };
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        /// The recompiled code's own lookup (`PPC_LOOKUP_FUNC`).
        fn saints_recomp_lookup_func(base: *mut u8, guest: u32) -> *const c_void;
    }

    /// The entry point, `_xstart`.
    const ENTRY_POINT: u32 = 0x8271_78B0;

    #[test]
    fn the_code_finds_every_function_where_it_was_filled_in() {
        let memory = GuestMemory::reserve().unwrap();
        let count = fill(&memory).unwrap();
        assert!(count > 0);
        assert_eq!(count, mappings().count());

        for (guest, host) in mappings() {
            // SAFETY: the table is committed and filled; no guest threads.
            let found = unsafe { saints_recomp_lookup_func(memory.base(), guest as u32) };
            assert_eq!(found, host, "lookup of {guest:#X}");
        }

        let entry_point = mappings().find(|&(guest, _)| guest == ENTRY_POINT as usize);
        assert!(
            entry_point.is_some(),
            "no recompiled function at the entry point"
        );
    }

    #[test]
    fn slots_with_no_function_stay_null() {
        let memory = GuestMemory::reserve().unwrap();
        fill(&memory).unwrap();
        // The first function starts at the code base and is longer than one
        // instruction, so nothing starts at the next one.
        let inside_a_function = PPC_CODE_BASE + 4;
        assert!(mappings().all(|(guest, _)| guest != inside_a_function as usize));
        // SAFETY: as above.
        let found = unsafe { saints_recomp_lookup_func(memory.base(), inside_a_function) };
        assert!(found.is_null());
    }

    #[test]
    fn slots_cover_exactly_the_code_range() {
        assert_eq!(slot(PPC_CODE_BASE as usize), Some(FUNCTION_TABLE_BASE));
        let last = PPC_CODE_BASE as usize + PPC_CODE_SIZE as usize - 4;
        assert_eq!(
            slot(last).map(|s| s as u64 + 8),
            Some(FUNCTION_TABLE_BASE as u64 + FUNCTION_TABLE_SIZE as u64)
        );
        assert_eq!(slot(PPC_CODE_BASE as usize - 4), None);
        assert_eq!(slot(PPC_CODE_BASE as usize + PPC_CODE_SIZE as usize), None);
        assert_eq!(slot(PPC_CODE_BASE as usize + 2), None);
    }
}
