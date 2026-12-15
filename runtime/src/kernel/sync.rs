//! Host-side waiting for guest synchronisation objects that live in guest
//! memory (critical sections, and later dispatcher objects): the guest bytes
//! hold the object's state, and a host semaphore per object, found by its
//! guest address, is what blocked threads sleep on.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::memory::GuestMemory;

pub struct Semaphore {
    count: Mutex<u32>,
    available: Condvar,
}

impl Semaphore {
    fn new() -> Semaphore {
        Semaphore {
            count: Mutex::new(0),
            available: Condvar::new(),
        }
    }

    /// Waits until the count is above zero, and takes one.
    pub fn acquire(&self) {
        let mut count = self
            .available
            .wait_while(self.count.lock().unwrap(), |c| *c == 0)
            .unwrap();
        *count -= 1;
    }

    pub fn release(&self) {
        *self.count.lock().unwrap() += 1;
        self.available.notify_one();
    }
}

/// The semaphore for the guest object at `address`, created on first use.
/// Never removed: a guest object's memory may be reused for another, which
/// then shares it, harmlessly, as each wakes only as many as it releases.
pub fn semaphore(address: u32) -> Arc<Semaphore> {
    static TABLE: OnceLock<Mutex<HashMap<u32, Arc<Semaphore>>>> = OnceLock::new();
    let mut table = TABLE.get_or_init(Default::default).lock().unwrap();
    table
        .entry(address)
        .or_insert_with(|| Arc::new(Semaphore::new()))
        .clone()
}

/// Atomically adds `delta` to the big-endian i32 at `address` and returns
/// the new value.
pub fn atomic_add(mem: &GuestMemory, address: u32, delta: i32) -> i32 {
    let word = mem.atomic_u32(address);
    let mut current = word.load(Ordering::SeqCst);
    loop {
        let new = (u32::from_be(current) as i32).wrapping_add(delta);
        match word.compare_exchange_weak(
            current,
            (new as u32).to_be(),
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => return new,
            Err(actual) => current = actual,
        }
    }
}

/// Atomically sets the big-endian u32 at `address` to `new` if it is
/// `expected`. Returns whether it did.
pub fn compare_exchange(mem: &GuestMemory, address: u32, expected: u32, new: u32) -> bool {
    mem.atomic_u32(address)
        .compare_exchange(
            expected.to_be(),
            new.to_be(),
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok()
}
