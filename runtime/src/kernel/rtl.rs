//! Run-time library: critical sections, filling memory.

use super::abi::{Cx, imports};
use super::status;
use super::sync;
use crate::memory::GuestMemory;

/// `RTL_CRITICAL_SECTION`: a dispatcher header (16 bytes: u8 type, u8 spin
/// count / 256, ...), then these. The lock count is -1 when free, else the
/// number of threads holding or waiting for it, minus one, counting each
/// recursive entry by the owner.
mod cs {
    pub const SIZE: u32 = 0x1C;
    pub const SPIN: u32 = 0x01;
    pub const LOCK_COUNT: u32 = 0x10;
    pub const RECURSION_COUNT: u32 = 0x14;
    /// The owner's KTHREAD.
    pub const OWNER: u32 = 0x18;
}

/// Dispatcher object type of the event a critical section's header is.
const SYNCHRONIZATION_EVENT: u8 = 1;

/// Initialises the critical section at `address` as free.
pub fn init_critical_section(mem: &GuestMemory, address: u32, spin_count: u32) {
    mem.fill(address, cs::SIZE, 0);
    mem.store_u8(address, SYNCHRONIZATION_EVENT);
    mem.store_u8(address + cs::SPIN, spin_count.div_ceil(256).min(255) as u8);
    mem.store_u32(address + cs::LOCK_COUNT, -1i32 as u32);
}

/// The calling guest thread's KTHREAD, from its PCR.
fn current_thread(cx: &Cx) -> u32 {
    super::thread::current_kthread(cx.mem, cx.ctx)
}

imports! {
    /// Fills `length` bytes (rounded down to whole words) at `destination`
    /// with the word `pattern`.
    fn RtlFillMemoryUlong(cx, destination: u32, length: u32, pattern: u32) {
        for i in 0..length / 4 {
            cx.mem.store_u32(destination + i * 4, pattern);
        }
    }

    fn RtlInitializeCriticalSection(cx, section: u32) {
        init_critical_section(cx.mem, section, 0);
    }

    fn RtlInitializeCriticalSectionAndSpinCount(cx, section: u32, spin_count: u32) -> u32 {
        init_critical_section(cx.mem, section, spin_count);
        status::SUCCESS
    }

    /// Takes the section, waiting for its owner to leave it. The owner may
    /// enter again.
    fn RtlEnterCriticalSection(cx, section: u32) {
        let me = current_thread(cx);
        if sync::atomic_add(cx.mem, section + cs::LOCK_COUNT, 1) != 0 {
            if cx.mem.load_u32(section + cs::OWNER) == me {
                let count = cx.mem.load_u32(section + cs::RECURSION_COUNT);
                cx.mem.store_u32(section + cs::RECURSION_COUNT, count + 1);
                return;
            }
            // Held by another thread, which hands it over as it leaves.
            sync::semaphore(section).acquire();
        }
        cx.mem.store_u32(section + cs::OWNER, me);
        cx.mem.store_u32(section + cs::RECURSION_COUNT, 1);
    }

    /// Takes the section if it is free or already the caller's.
    fn RtlTryEnterCriticalSection(cx, section: u32) -> bool {
        let me = current_thread(cx);
        if sync::compare_exchange(cx.mem, section + cs::LOCK_COUNT, -1i32 as u32, 0) {
            cx.mem.store_u32(section + cs::OWNER, me);
            cx.mem.store_u32(section + cs::RECURSION_COUNT, 1);
            true
        } else if cx.mem.load_u32(section + cs::OWNER) == me {
            sync::atomic_add(cx.mem, section + cs::LOCK_COUNT, 1);
            let count = cx.mem.load_u32(section + cs::RECURSION_COUNT);
            cx.mem.store_u32(section + cs::RECURSION_COUNT, count + 1);
            true
        } else {
            false
        }
    }

    /// Leaves the section once; on the owner's last leave, hands it to a
    /// waiting thread if there is one.
    fn RtlLeaveCriticalSection(cx, section: u32) {
        let count = cx.mem.load_u32(section + cs::RECURSION_COUNT).wrapping_sub(1);
        cx.mem.store_u32(section + cs::RECURSION_COUNT, count);
        if count != 0 {
            sync::atomic_add(cx.mem, section + cs::LOCK_COUNT, -1);
            return;
        }
        cx.mem.store_u32(section + cs::OWNER, 0);
        if sync::atomic_add(cx.mem, section + cs::LOCK_COUNT, -1) >= 0 {
            sync::semaphore(section).release();
        }
    }
}
