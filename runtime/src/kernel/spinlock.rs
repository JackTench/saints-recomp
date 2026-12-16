//! Spin locks: a 32-bit word in guest memory, 0 when free, else the owning
//! thread's processor control region address (r13), as Xenia stores it.
//!
//! On the console, a thread holding one runs at `DISPATCH_LEVEL`, so it is
//! not switched out until it releases it. Host threads can be, so a waiting
//! thread yields after spinning for a while rather than spinning on.

use std::sync::atomic::Ordering;

use super::abi::{Cx, imports};
use super::irql::{self, DISPATCH_LEVEL};
use super::sync;

/// Spins before each yield to the host scheduler.
const SPINS_BEFORE_YIELD: u32 = 1000;

/// Takes the lock at `lock` for the calling thread, waiting while another
/// holds it. Taking one the caller already holds would never return on the
/// console, so it stops the program instead.
fn acquire(cx: &Cx, function: &str, lock: u32) {
    let me = cx.ctx.r13.u32();
    let mut spins = 0;
    while !sync::compare_exchange(cx.mem, lock, 0, me) {
        if cx.mem.load_u32(lock) == me {
            eprintln!(
                "error: {function} of spin lock {lock:#010X}, which the thread already holds, \
                 called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        }
        spins += 1;
        if spins % SPINS_BEFORE_YIELD == 0 {
            std::thread::yield_now();
        } else {
            std::hint::spin_loop();
        }
    }
}

fn release(cx: &Cx, lock: u32) {
    cx.mem.atomic_u32(lock).store(0, Ordering::SeqCst);
}

imports! {
    /// Takes the lock, for a caller already at `DISPATCH_LEVEL`.
    fn KeAcquireSpinLockAtRaisedIrql(cx, lock: u32) {
        acquire(cx, "KeAcquireSpinLockAtRaisedIrql", lock);
    }

    /// Releases the lock, leaving the IRQL as it is.
    fn KeReleaseSpinLockFromRaisedIrql(cx, lock: u32) {
        release(cx, lock);
    }

    /// Raises the IRQL to `DISPATCH_LEVEL` and takes the lock; returns the
    /// IRQL before, for `KfReleaseSpinLock`.
    fn KfAcquireSpinLock(cx, lock: u32) -> u8 {
        let old_irql = irql::set(DISPATCH_LEVEL);
        acquire(cx, "KfAcquireSpinLock", lock);
        old_irql
    }

    /// Releases the lock and lowers the IRQL back to `old_irql`.
    fn KfReleaseSpinLock(cx, lock: u32, old_irql: u8) {
        release(cx, lock);
        irql::set(old_irql);
    }
}
