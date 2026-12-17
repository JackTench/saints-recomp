//! The dispatcher: waiting for, and signalling, the kernel's waitable objects
//! (events, semaphores, mutants, threads), which live in guest memory with a
//! `DISPATCHER_HEADER` at their start, as on the console.
//!
//! The game initialises most of them itself (KeInitializeEvent is inlined),
//! so an object is only its guest bytes: its type and signal state are read
//! from the header each time. Every change to a signal state is made under
//! one lock, as the console's dispatcher lock, and wakes every waiter, which
//! then looks at its objects again: simple, and correct whatever the guest
//! does between calls.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::abi::{Cx, imports};
use super::handles::Object;
use super::status;
use crate::memory::GuestMemory;

/// `DISPATCHER_HEADER`, at the start of every waitable object.
pub mod header {
    pub const SIZE: u32 = 0x10;
    /// u8: the object type (see [`super::kind`]).
    pub const TYPE: u32 = 0x00;
    /// u8: the object's size in 32-bit words.
    pub const SIZE_WORDS: u32 = 0x02;
    /// i32: above zero when signalled.
    pub const SIGNAL_STATE: u32 = 0x04;
    /// `LIST_ENTRY` of waiting threads, pointing at itself when empty.
    pub const WAIT_LIST: u32 = 0x08;
}

/// Dispatcher object types.
pub mod kind {
    /// An event that stays signalled until reset.
    pub const NOTIFICATION_EVENT: u8 = 0;
    /// An event that a satisfied wait resets (auto-reset).
    pub const SYNCHRONIZATION_EVENT: u8 = 1;
    pub const MUTANT: u8 = 2;
    pub const SEMAPHORE: u8 = 5;
    /// Signalled once the thread has ended.
    pub const THREAD: u8 = 6;
}

/// `KMUTANT`: a dispatcher header, then these. Its signal state is 1 when
/// free, else 1 minus the owner's recursion count.
pub mod mutant {
    pub const SIZE: u32 = 0x20;
    /// `LIST_ENTRY` in the owning thread's list of mutants.
    pub const LIST_ENTRY: u32 = 0x10;
    /// The owner's KTHREAD, or 0.
    pub const OWNER: u32 = 0x18;
}

/// `KSEMAPHORE`: a dispatcher header (its signal state is the count), then
/// the most the count may be.
pub mod semaphore {
    pub const SIZE: u32 = 0x14;
    pub const LIMIT: u32 = 0x10;
}

/// `WaitForMultipleObjects`' wait types.
const WAIT_ALL: u32 = 0;
const WAIT_ANY: u32 = 1;

/// The most objects one wait takes, as on NT.
const MAXIMUM_WAIT_OBJECTS: u32 = 64;

/// The dispatcher lock, and the condition every waiter sleeps on.
static LOCK: Mutex<()> = Mutex::new(());
static CHANGED: Condvar = Condvar::new();

/// Takes the dispatcher lock: every read-modify-write of a signal state, and
/// every wait's check, is made holding it.
fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Wakes every waiter to look at its objects again. Call holding the lock,
/// after changing a signal state.
fn wake_all() {
    CHANGED.notify_all();
}

/// Fills in the dispatcher header of an object of `size` bytes at `address`,
/// zeroing the rest.
pub fn init_header(mem: &GuestMemory, address: u32, kind: u8, size: u32, signal_state: i32) {
    mem.fill(address, size, 0);
    mem.store_u8(address + header::TYPE, kind);
    mem.store_u8(address + header::SIZE_WORDS, (size / 4) as u8);
    mem.store_u32(address + header::SIGNAL_STATE, signal_state as u32);
    let wait_list = address + header::WAIT_LIST;
    mem.store_u32(wait_list, wait_list);
    mem.store_u32(wait_list + 4, wait_list);
}

fn signal_state(mem: &GuestMemory, object: u32) -> i32 {
    mem.load_u32(object + header::SIGNAL_STATE) as i32
}

fn set_signal_state(mem: &GuestMemory, object: u32, state: i32) {
    mem.store_u32(object + header::SIGNAL_STATE, state as u32);
}

/// Stops on an object type the dispatcher does not handle yet.
fn unsupported(object: u32, kind: u8) -> ! {
    eprintln!(
        "error: wait on dispatcher object {object:#010X} of type {kind}, which is not supported yet"
    );
    std::process::abort();
}

/// Whether a wait by thread `me` (its KTHREAD) on `object` is satisfied now.
fn is_signalled(mem: &GuestMemory, object: u32, me: u32) -> bool {
    match mem.load_u8(object + header::TYPE) {
        kind::MUTANT => signal_state(mem, object) > 0 || mem.load_u32(object + mutant::OWNER) == me,
        kind::NOTIFICATION_EVENT | kind::SYNCHRONIZATION_EVENT | kind::SEMAPHORE | kind::THREAD => {
            signal_state(mem, object) > 0
        }
        other => unsupported(object, other),
    }
}

/// Takes what a satisfied wait takes: a synchronization event resets, a
/// semaphore's count goes down, a mutant becomes (more) owned by `me`.
fn satisfy(mem: &GuestMemory, object: u32, me: u32) {
    match mem.load_u8(object + header::TYPE) {
        kind::SYNCHRONIZATION_EVENT => set_signal_state(mem, object, 0),
        kind::SEMAPHORE => set_signal_state(mem, object, signal_state(mem, object) - 1),
        kind::MUTANT => {
            set_signal_state(mem, object, signal_state(mem, object) - 1);
            mem.store_u32(object + mutant::OWNER, me);
        }
        _ => {}
    }
}

/// When a wait with the timeout at `timeout_ptr` gives up: never if the
/// pointer is null. The timeout is in 100 ns units, relative if negative,
/// else an absolute system time; 0 only polls.
fn deadline(mem: &GuestMemory, timeout_ptr: u32) -> Option<Instant> {
    if timeout_ptr == 0 {
        return None;
    }
    let timeout = mem.load_u64(timeout_ptr) as i64;
    let ticks = if timeout < 0 {
        timeout.unsigned_abs()
    } else {
        (timeout as u64).saturating_sub(super::time::system_time())
    };
    Some(Instant::now() + Duration::from_nanos(ticks.saturating_mul(100)))
}

/// Waits until `objects` are signalled (all, or with `any` one of them),
/// for thread `me`, or the deadline passes. Returns the status the wait
/// imports do: `WAIT_0 + index` (for `any`, the first signalled; else 0), or
/// `TIMEOUT`.
pub fn wait(
    mem: &GuestMemory,
    me: u32,
    objects: &[u32],
    any: bool,
    deadline: Option<Instant>,
) -> u32 {
    let mut guard = lock();
    loop {
        if any {
            if let Some(index) = objects.iter().position(|&o| is_signalled(mem, o, me)) {
                satisfy(mem, objects[index], me);
                wake_all();
                return status::WAIT_0 + index as u32;
            }
        } else if objects.iter().all(|&o| is_signalled(mem, o, me)) {
            for &object in objects {
                satisfy(mem, object, me);
            }
            wake_all();
            return status::WAIT_0;
        }
        guard = match deadline {
            None => CHANGED.wait(guard).unwrap_or_else(|p| p.into_inner()),
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return status::TIMEOUT;
                }
                CHANGED
                    .wait_timeout(guard, deadline - now)
                    .unwrap_or_else(|p| p.into_inner())
                    .0
            }
        };
    }
}

/// Signals an event: returns its previous signal state.
pub fn set_event(mem: &GuestMemory, event: u32) -> i32 {
    let _guard = lock();
    let previous = signal_state(mem, event);
    set_signal_state(mem, event, 1);
    wake_all();
    previous
}

/// Resets an event: returns its previous signal state.
pub fn reset_event(mem: &GuestMemory, event: u32) -> i32 {
    let _guard = lock();
    let previous = signal_state(mem, event);
    set_signal_state(mem, event, 0);
    previous
}

/// Adds `count` to a semaphore's count: returns the previous count, or None
/// (leaving it) if that would pass its limit.
pub fn release_semaphore(mem: &GuestMemory, semaphore: u32, count: i32) -> Option<i32> {
    let _guard = lock();
    let previous = signal_state(mem, semaphore);
    let limit = mem.load_u32(semaphore + semaphore::LIMIT) as i32;
    let new = previous.checked_add(count).filter(|&new| new <= limit)?;
    set_signal_state(mem, semaphore, new);
    wake_all();
    Some(previous)
}

/// Releases a mutant once, by its owner `me`: returns its previous signal
/// state, or None if `me` does not own it.
pub fn release_mutant(mem: &GuestMemory, mutant_object: u32, me: u32) -> Option<i32> {
    let _guard = lock();
    if mem.load_u32(mutant_object + mutant::OWNER) != me || signal_state(mem, mutant_object) > 0 {
        return None;
    }
    let previous = signal_state(mem, mutant_object);
    set_signal_state(mem, mutant_object, previous + 1);
    if previous + 1 == 1 {
        mem.store_u32(mutant_object + mutant::OWNER, 0);
    }
    wake_all();
    Some(previous)
}

/// Marks a thread object signalled: the thread has ended.
pub fn thread_ended(mem: &GuestMemory, kthread: u32) {
    let _guard = lock();
    set_signal_state(mem, kthread, 1);
    wake_all();
}

/// The calling thread's KTHREAD.
fn me(cx: &Cx) -> u32 {
    super::thread::current_kthread(cx.mem, cx.ctx)
}

/// The dispatcher object a handle refers to: for a notification listener,
/// the event it is signalled through.
fn object_of(handle: u32) -> Result<u32, u32> {
    match super::get().handles.get(handle) {
        Some(Object::Dispatcher(address) | Object::NotifyListener(address)) => Ok(address),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// The objects behind `count` handles at `handles_ptr`.
pub fn objects_of(mem: &GuestMemory, handles_ptr: u32, count: u32) -> Result<Vec<u32>, u32> {
    (0..count)
        .map(|i| object_of(mem.load_u32(handles_ptr + i * 4)))
        .collect()
}

/// `WaitForMultipleObjects`' wait type as "any", or None if not one.
fn wait_any(wait_type: u32) -> Option<bool> {
    match wait_type {
        WAIT_ANY => Some(true),
        WAIT_ALL => Some(false),
        _ => None,
    }
}

// Alertable waits are not woken for APCs: none are ever queued here.
imports! {
    fn KeWaitForSingleObject(
        cx,
        object: u32,
        wait_reason: u32,
        wait_mode: u32,
        alertable: bool,
        timeout_ptr: u32,
    ) -> u32 {
        wait(cx.mem, me(cx), &[object], true, deadline(cx.mem, timeout_ptr))
    }

    fn KeWaitForMultipleObjects(
        cx,
        count: u32,
        objects_ptr: u32,
        wait_type: u32,
        wait_reason: u32,
        wait_mode: u32,
        alertable: bool,
        timeout_ptr: u32,
        wait_blocks: u32,
    ) -> u32 {
        let Some(any) = wait_any(wait_type) else {
            return status::INVALID_PARAMETER;
        };
        if count == 0 || count > MAXIMUM_WAIT_OBJECTS {
            return status::INVALID_PARAMETER;
        }
        let objects: Vec<u32> = (0..count).map(|i| cx.mem.load_u32(objects_ptr + i * 4)).collect();
        wait(cx.mem, me(cx), &objects, any, deadline(cx.mem, timeout_ptr))
    }

    fn NtWaitForSingleObjectEx(
        cx,
        handle: u32,
        wait_mode: u32,
        alertable: bool,
        timeout_ptr: u32,
    ) -> u32 {
        match object_of(handle) {
            Ok(object) => wait(cx.mem, me(cx), &[object], true, deadline(cx.mem, timeout_ptr)),
            Err(result) => result,
        }
    }

    fn NtWaitForMultipleObjectsEx(
        cx,
        count: u32,
        handles_ptr: u32,
        wait_type: u32,
        wait_mode: u32,
        alertable: bool,
        timeout_ptr: u32,
    ) -> u32 {
        let Some(any) = wait_any(wait_type) else {
            return status::INVALID_PARAMETER;
        };
        if count == 0 || count > MAXIMUM_WAIT_OBJECTS {
            return status::INVALID_PARAMETER;
        }
        match objects_of(cx.mem, handles_ptr, count) {
            Ok(objects) => wait(cx.mem, me(cx), &objects, any, deadline(cx.mem, timeout_ptr)),
            Err(result) => result,
        }
    }

    /// Sleeps for the interval at `interval_ptr` (as a wait's timeout).
    fn KeDelayExecutionThread(cx, wait_mode: u32, alertable: bool, interval_ptr: u32) -> u32 {
        match deadline(cx.mem, interval_ptr) {
            Some(until) => {
                let now = Instant::now();
                if until > now {
                    std::thread::sleep(until - now);
                } else {
                    std::thread::yield_now();
                }
            }
            None => std::thread::yield_now(),
        }
        status::SUCCESS
    }

    /// Signals an event; returns its previous state.
    fn KeSetEvent(cx, event: u32, increment: u32, will_wait: bool) -> i32 {
        set_event(cx.mem, event)
    }

    fn KeResetEvent(cx, event: u32) -> i32 {
        reset_event(cx.mem, event)
    }

    fn NtSetEvent(cx, handle: u32, previous_state_ptr: u32) -> u32 {
        match object_of(handle) {
            Ok(event) => {
                let previous = set_event(cx.mem, event);
                if previous_state_ptr != 0 {
                    cx.mem.store_u32(previous_state_ptr, previous as u32);
                }
                status::SUCCESS
            }
            Err(result) => result,
        }
    }

    fn NtClearEvent(cx, handle: u32) -> u32 {
        match object_of(handle) {
            Ok(event) => {
                reset_event(cx.mem, event);
                status::SUCCESS
            }
            Err(result) => result,
        }
    }

    fn KeInitializeSemaphore(cx, semaphore_object: u32, count: i32, limit: i32) {
        init_header(cx.mem, semaphore_object, kind::SEMAPHORE, semaphore::SIZE, count);
        cx.mem.store_u32(semaphore_object + semaphore::LIMIT, limit as u32);
    }

    /// Adds `adjustment` to a semaphore's count; returns the count before.
    /// Passing the limit raises an exception on the console; here it stops
    /// the program.
    fn KeReleaseSemaphore(
        cx,
        semaphore_object: u32,
        increment: u32,
        adjustment: i32,
        will_wait: bool,
    ) -> i32 {
        release_semaphore(cx.mem, semaphore_object, adjustment).unwrap_or_else(|| {
            eprintln!(
                "error: KeReleaseSemaphore past the limit of semaphore {semaphore_object:#010X}, \
                 called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        })
    }

    fn NtReleaseSemaphore(cx, handle: u32, count: i32, previous_count_ptr: u32) -> u32 {
        let semaphore_object = match object_of(handle) {
            Ok(object) => object,
            Err(result) => return result,
        };
        match release_semaphore(cx.mem, semaphore_object, count) {
            Some(previous) => {
                if previous_count_ptr != 0 {
                    cx.mem.store_u32(previous_count_ptr, previous as u32);
                }
                status::SUCCESS
            }
            None => status::SEMAPHORE_LIMIT_EXCEEDED,
        }
    }

    fn NtReleaseMutant(cx, handle: u32, previous_count_ptr: u32) -> u32 {
        let mutant_object = match object_of(handle) {
            Ok(object) => object,
            Err(result) => return result,
        };
        match release_mutant(cx.mem, mutant_object, me(cx)) {
            Some(previous) => {
                if previous_count_ptr != 0 {
                    cx.mem.store_u32(previous_count_ptr, previous as u32);
                }
                status::SUCCESS
            }
            None => status::MUTANT_NOT_OWNED,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u32 = 0x4000_0000;
    const ME: u32 = 0x7E00_1000;
    const OTHER: u32 = 0x7E00_2000;

    fn memory() -> &'static GuestMemory {
        let mem = Box::leak(Box::new(GuestMemory::reserve().unwrap()));
        mem.commit(BASE, 0x1000).unwrap();
        mem
    }

    fn soon() -> Option<Instant> {
        Some(Instant::now() + Duration::from_millis(20))
    }

    #[test]
    fn events_reset_by_kind() {
        let mem = memory();
        let (notification, synchronization) = (BASE, BASE + 0x10);
        init_header(mem, notification, kind::NOTIFICATION_EVENT, header::SIZE, 1);
        init_header(
            mem,
            synchronization,
            kind::SYNCHRONIZATION_EVENT,
            header::SIZE,
            1,
        );
        // A notification event stays signalled through waits.
        assert_eq!(wait(mem, ME, &[notification], true, None), status::WAIT_0);
        assert_eq!(wait(mem, ME, &[notification], true, None), status::WAIT_0);
        // A synchronization event lets one wait through, then resets.
        assert_eq!(
            wait(mem, ME, &[synchronization], true, None),
            status::WAIT_0
        );
        assert_eq!(
            wait(mem, ME, &[synchronization], true, soon()),
            status::TIMEOUT
        );
        assert_eq!(set_event(mem, synchronization), 0);
        assert_eq!(reset_event(mem, notification), 1);
        // Wait-any gives the index of the signalled one.
        assert_eq!(
            wait(mem, ME, &[notification, synchronization], true, None),
            status::WAIT_0 + 1
        );
        // Wait-all waits for every one.
        assert_eq!(
            wait(mem, ME, &[notification, synchronization], false, soon()),
            status::TIMEOUT
        );
    }

    #[test]
    fn semaphores_count_to_their_limit() {
        let mem = memory();
        init_header(mem, BASE, kind::SEMAPHORE, semaphore::SIZE, 1);
        mem.store_u32(BASE + semaphore::LIMIT, 2);
        assert_eq!(wait(mem, ME, &[BASE], true, None), status::WAIT_0);
        assert_eq!(wait(mem, ME, &[BASE], true, soon()), status::TIMEOUT);
        assert_eq!(release_semaphore(mem, BASE, 2), Some(0));
        assert_eq!(release_semaphore(mem, BASE, 1), None);
        assert_eq!(signal_state(mem, BASE), 2);
    }

    #[test]
    fn mutants_are_recursive_for_their_owner() {
        let mem = memory();
        init_header(mem, BASE, kind::MUTANT, mutant::SIZE, 1);
        assert_eq!(wait(mem, ME, &[BASE], true, None), status::WAIT_0);
        assert_eq!(wait(mem, ME, &[BASE], true, None), status::WAIT_0);
        assert_eq!(wait(mem, OTHER, &[BASE], true, soon()), status::TIMEOUT);
        assert_eq!(release_mutant(mem, BASE, OTHER), None);
        assert_eq!(release_mutant(mem, BASE, ME), Some(-1));
        assert_eq!(release_mutant(mem, BASE, ME), Some(0));
        assert_eq!(release_mutant(mem, BASE, ME), None);
        assert_eq!(wait(mem, OTHER, &[BASE], true, None), status::WAIT_0);
    }

    #[test]
    fn signalling_wakes_a_waiter_on_another_thread() {
        let mem = memory();
        init_header(mem, BASE, kind::SYNCHRONIZATION_EVENT, header::SIZE, 0);
        let waiter = std::thread::spawn(move || {
            wait(
                mem,
                OTHER,
                &[BASE],
                true,
                Some(Instant::now() + Duration::from_secs(5)),
            )
        });
        std::thread::sleep(Duration::from_millis(20));
        set_event(mem, BASE);
        assert_eq!(waiter.join().unwrap(), status::WAIT_0);
        assert_eq!(signal_state(mem, BASE), 0);
    }
}
