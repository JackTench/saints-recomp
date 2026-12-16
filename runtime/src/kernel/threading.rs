//! Threads, as the game asks about them: creating and resuming them,
//! thread-local storage, the process.

use super::abi::imports;
use super::handles::Object;
use super::status;
use super::thread::{self, Start, current_tls, tls_slot};

/// `ExCreateThread` flag: the thread waits to be resumed. The flags' other
/// bits (priority, and the hardware threads it may run on, from bit 24) do
/// not matter with a host thread per guest thread.
const CREATE_SUSPENDED: u32 = 0x1;
/// `ExCreateThread` flag: give back the thread object's address (its
/// KTHREAD), not a handle, as Direct3D asks for its own threads (and Xenia
/// does).
const CREATE_RETURNS_OBJECT: u32 = 0x80;
/// The top byte of the creation flags: the hardware threads (bit n for
/// thread n) the new thread may run on, or 0 for no preference. The game
/// pins its job system's workers this way; their code reads the processor
/// number from the PCR to find its own slot.
const CREATE_PROCESSOR_SHIFT: u32 = 24;

/// The smallest stack a thread gets, as on the console.
const MIN_STACK_SIZE: u32 = 0x4000;

/// What `KeGetCurrentProcessType` says the game runs as: a title (user
/// process), not the system.
const PROCESS_TYPE_TITLE: u32 = 1;

/// `KeTlsAlloc` when every slot is taken.
const TLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;

imports! {
    /// Creates a thread running `start_address(start_context)`, or, through
    /// the title's XAPI start-up routine if it gives one,
    /// `xapi_thread_startup(start_address, start_context)`. Stores its handle
    /// (or with `CREATE_RETURNS_OBJECT`, its KTHREAD) and id, where the
    /// pointers are not null.
    fn ExCreateThread(
        cx,
        handle_ptr: u32,
        stack_size: u32,
        thread_id_ptr: u32,
        xapi_thread_startup: u32,
        start_address: u32,
        start_context: u32,
        creation_flags: u32,
    ) -> u32 {
        let kernel = super::get();
        let stack_size = if stack_size == 0 { kernel.xex.stack_size } else { stack_size };
        let stack_size = stack_size.next_multiple_of(0x1000).max(MIN_STACK_SIZE);
        let (entry, args) = if xapi_thread_startup != 0 {
            (xapi_thread_startup, [start_address as u64, start_context as u64])
        } else {
            (start_address, [start_context as u64, 0])
        };
        let start = Start {
            entry,
            stack_size,
            args,
            suspended: creation_flags & CREATE_SUSPENDED != 0,
            processor: initial_processor(creation_flags >> CREATE_PROCESSOR_SHIFT),
        };
        let spawned = match thread::spawn(kernel, start) {
            Ok(spawned) => spawned,
            Err(err) => {
                eprintln!("warning: ExCreateThread: {err}");
                return status::NO_MEMORY;
            }
        };
        if handle_ptr != 0 {
            let handle = if creation_flags & CREATE_RETURNS_OBJECT != 0 {
                spawned.kthread
            } else {
                kernel.handles.insert(Object::Dispatcher(spawned.kthread))
            };
            cx.mem.store_u32(handle_ptr, handle);
        }
        if thread_id_ptr != 0 {
            cx.mem.store_u32(thread_id_ptr, spawned.id);
        }
        status::SUCCESS
    }

    /// Sets the base priority of the thread with the KTHREAD at `kthread`, and
    /// returns its previous one. Kept only to be given back: host threads run
    /// at the host's priorities.
    fn KeSetBasePriorityThread(cx, kthread: u32, priority: i32) -> i32 {
        let kernel = super::get();
        let mut threads = kernel.threads.lock().unwrap();
        match threads.values_mut().find(|thread| thread.kthread == kthread) {
            Some(thread) => std::mem::replace(&mut thread.base_priority, priority),
            None => 0,
        }
    }

    /// The base priority of the thread with the KTHREAD at `kthread`: the
    /// last one [`KeSetBasePriorityThread`] gave it, else 0 (normal), which
    /// it starts with.
    fn KeQueryBasePriorityThread(cx, kthread: u32) -> i32 {
        let kernel = super::get();
        let threads = kernel.threads.lock().unwrap();
        threads
            .values()
            .find(|thread| thread.kthread == kthread)
            .map_or(0, |thread| thread.base_priority)
    }

    /// Sets whether the thread with the KTHREAD at `kthread` is kept from
    /// the scheduler's temporary priority boosts; returns the setting
    /// before. Only recorded: host threads are scheduled by the host.
    fn KeSetDisableBoostThread(cx, kthread: u32, disable: bool) -> bool {
        let kernel = super::get();
        let mut threads = kernel.threads.lock().unwrap();
        match threads.values_mut().find(|thread| thread.kthread == kthread) {
            Some(thread) => std::mem::replace(&mut thread.disable_boost, disable),
            None => false,
        }
    }

    /// Restricts the thread with the KTHREAD at `kthread` to the hardware
    /// threads in `affinity` (bit n for hardware thread n), and stores the
    /// mask of the one it ran on at `previous_affinity_ptr` (if not null).
    /// Unlike NT's, it returns a status, not the previous mask.
    fn KeSetAffinityThread(cx, kthread: u32, affinity: u32, previous_affinity_ptr: u32) -> u32 {
        if affinity == 0 || affinity >> thread::HARDWARE_THREADS != 0 {
            return status::INVALID_PARAMETER;
        }
        let Some(previous) = thread::set_affinity(super::get(), kthread, affinity) else {
            return status::INVALID_PARAMETER;
        };
        if previous_affinity_ptr != 0 {
            cx.mem.store_u32(previous_affinity_ptr, previous);
        }
        status::SUCCESS
    }

    /// Ends the calling thread with `exit_status`: what XAPI's thread
    /// start-up calls once the thread's function returns. Its object is
    /// signalled, so waits on it end. The status is not kept: nothing the
    /// game imports reads it back.
    // Returns (): imports' bodies need a result type, and one that never
    // returns would otherwise be typed `!`.
    #[allow(clippy::unused_unit)]
    fn ExTerminateThread(cx, exit_status: u32) -> () {
        // Traced here, as the call never returns to be traced after.
        super::abi::trace(
            cx,
            "ExTerminateThread",
            &[("exit_status", &|out: &mut String| {
                super::abi::Arg::trace(&exit_status, out)
            })],
            None,
        );
        thread::exit()
    }

    /// Resumes the thread with the KTHREAD at `kthread` once; returns its
    /// suspend count before.
    fn KeResumeThread(cx, kthread: u32) -> u32 {
        thread::suspension_of(super::get(), kthread).map_or(0, |s| s.resume())
    }

    /// Resumes a thread once, by handle, and stores its suspend count before
    /// at `suspend_count_ptr` (if not null).
    fn NtResumeThread(cx, handle: u32, suspend_count_ptr: u32) -> u32 {
        let kernel = super::get();
        let Some(Object::Dispatcher(kthread)) = kernel.handles.get(handle) else {
            return status::INVALID_HANDLE;
        };
        let Some(suspension) = thread::suspension_of(kernel, kthread) else {
            return status::OBJECT_TYPE_MISMATCH;
        };
        let previous = suspension.resume();
        if suspend_count_ptr != 0 {
            cx.mem.store_u32(suspend_count_ptr, previous);
        }
        status::SUCCESS
    }

    /// Holds off kernel APCs to this thread until the matching
    /// `KeLeaveCriticalRegion`. None are ever queued here, so there is
    /// nothing to hold off.
    fn KeEnterCriticalRegion(cx) {}

    fn KeLeaveCriticalRegion(cx) {}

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

imports! {
    /// The kernel's do-nothing APC routine. Direct3D also calls it, with a
    /// buffer and a count, while it sets up the ring buffer; on the console
    /// that call does nothing either, as far as is known.
    fn KiApcNormalRoutineNop(cx, a: u32, b: u32) {}
}

/// The hardware thread a thread created with processor mask `mask` starts
/// on: the lowest in the mask, as [`thread::set_affinity`] moves threads, or
/// 0 for none. Bits past the console's six threads are ignored.
fn initial_processor(mask: u32) -> u8 {
    let mask = mask & ((1 << thread::HARDWARE_THREADS) - 1);
    if mask == 0 {
        0
    } else {
        mask.trailing_zeros() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::initial_processor;

    #[test]
    fn processor_from_creation_flags() {
        // The game's job system worker (creation flags 0x10000001) and
        // D3D's worker (0x04000080).
        assert_eq!(initial_processor(0x10000001 >> 24), 4);
        assert_eq!(initial_processor(0x04000080 >> 24), 2);
        assert_eq!(initial_processor(0), 0);
        assert_eq!(initial_processor(0xC0), 0);
        assert_eq!(initial_processor(0x30), 4);
    }
}
