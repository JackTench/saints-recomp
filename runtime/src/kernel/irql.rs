//! The interrupt request level (IRQL): how far the calling thread holds off
//! interrupts and the scheduler, which the console raises around short
//! stretches of hardware access and spin locks.
//!
//! There are no interrupts here to hold off, so the level is only recorded,
//! per thread, for the calls that return the level before. The game never
//! reads it from the processor control region itself, so it is kept on the
//! host side; each guest thread has a host thread of its own.

use std::cell::Cell;

use super::abi::imports;

/// Normal thread execution.
pub const PASSIVE_LEVEL: u8 = 0;
/// The scheduler is held off.
pub const DISPATCH_LEVEL: u8 = 2;

thread_local! {
    static IRQL: Cell<u8> = const { Cell::new(PASSIVE_LEVEL) };
}

/// Sets the calling thread's IRQL and returns the level before.
pub fn set(level: u8) -> u8 {
    IRQL.replace(level)
}

imports! {
    /// Raises the calling thread's IRQL to `DISPATCH_LEVEL`; returns the level
    /// before, for `KfLowerIrql`.
    fn KeRaiseIrqlToDpcLevel(cx) -> u8 {
        set(DISPATCH_LEVEL)
    }

    /// Lowers the calling thread's IRQL back to `new_irql`.
    fn KfLowerIrql(cx, new_irql: u8) {
        set(new_irql);
    }
}
