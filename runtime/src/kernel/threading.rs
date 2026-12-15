//! Threads, as the game asks about them: thread-local storage, the process.

use super::abi::imports;
use super::thread::{current_tls, tls_slot};

/// What `KeGetCurrentProcessType` says the game runs as: a title (user
/// process), not the system.
const PROCESS_TYPE_TITLE: u32 = 1;

/// `KeTlsAlloc` when every slot is taken.
const TLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;

imports! {
    fn KeGetCurrentProcessType(cx) -> u32 {
        PROCESS_TYPE_TITLE
    }

    /// Allocates a dynamic TLS slot, zero in every thread.
    fn KeTlsAlloc(cx) -> u32 {
        let mut slots = super::get().tls_slots.lock().unwrap();
        match slots.iter().position(|used| !used) {
            Some(index) => {
                slots[index] = true;
                index as u32
            }
            None => TLS_OUT_OF_INDEXES,
        }
    }

    /// Frees a TLS slot, and zeroes it in every thread for its next owner.
    fn KeTlsFree(cx, index: u32) -> bool {
        let kernel = super::get();
        let mut slots = kernel.tls_slots.lock().unwrap();
        match slots.get_mut(index as usize) {
            Some(used) if *used => {
                *used = false;
                for thread in kernel.threads.lock().unwrap().values() {
                    cx.mem.store_u32(tls_slot(thread.tls, index), 0);
                }
                true
            }
            _ => false,
        }
    }

    fn KeTlsGetValue(cx, index: u32) -> u32 {
        if index as usize >= super::get().tls_slots.lock().unwrap().len() {
            return 0;
        }
        cx.mem.load_u32(tls_slot(current_tls(cx.mem, cx.ctx), index))
    }

    fn KeTlsSetValue(cx, index: u32, value: u32) -> bool {
        if index as usize >= super::get().tls_slots.lock().unwrap().len() {
            return false;
        }
        cx.mem.store_u32(tls_slot(current_tls(cx.mem, cx.ctx), index), value);
        true
    }
}
