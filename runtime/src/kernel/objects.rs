//! Kernel objects the game creates through Nt* calls: dispatcher objects laid
//! out in guest memory, as the console's kernel lays them out, so that Ke*
//! calls (which take the object's address) can work on them too.
//!
//! The game holds them by handle (see [`super::handles`]), and can turn a
//! handle into the object's address with `ObReferenceObjectByHandle`.

use std::sync::OnceLock;

use super::abi::{Cx, imports};
use super::dispatcher::{header, init_header, kind, mutant, semaphore};
use super::handles::Object;
use super::status;
use crate::memory::GuestMemory;

/// The pseudo-handle for the calling thread (`NtCurrentThread`).
const CURRENT_THREAD: u32 = 0xFFFF_FFFE;

/// The address of the kernel's `ExThreadObjectType` variable, which the game
/// passes to `ObReferenceObjectByHandle` to ask for a thread; set when the
/// loader creates it.
pub static THREAD_OBJECT_TYPE: OnceLock<u32> = OnceLock::new();

/// `OBJECT_ATTRIBUTES`: three u32s, the last `OBJ_*` flags, which nothing
/// here needs.
#[derive(Clone, Copy, Debug)]
pub struct ObjectAttributes {
    /// A handle the name is relative to, or 0.
    pub root_directory: u32,
    /// `ANSI_STRING *`, or 0 for an unnamed object.
    pub name: u32,
}

impl ObjectAttributes {
    pub fn read(mem: &GuestMemory, address: u32) -> ObjectAttributes {
        ObjectAttributes {
            root_directory: mem.load_u32(address),
            name: mem.load_u32(address + 0x04),
        }
    }
}

/// Stops on a named object: names make objects shared, looked up by name,
/// which nothing here does yet.
fn refuse_named(cx: &Cx, function: &str, object_attributes: u32) {
    if object_attributes != 0 && ObjectAttributes::read(cx.mem, object_attributes).name != 0 {
        eprintln!(
            "error: {function} with a named object, which is not supported yet, called from {:#010X}",
            cx.ctx.lr as u32
        );
        std::process::abort();
    }
}

imports! {
    /// Stores at `object_ptr` the address of the object behind `handle`
    /// (the calling thread's KTHREAD for the current-thread pseudo-handle),
    /// if it is of `object_type`: a type variable's address, or 0 for any.
    /// Objects are never freed while referenced, as dispatcher objects'
    /// memory is never reused, so there is no reference to count.
    fn ObReferenceObjectByHandle(cx, handle: u32, object_type: u32, object_ptr: u32) -> u32 {
        let object = if handle == CURRENT_THREAD {
            super::thread::current_kthread(cx.mem, cx.ctx)
        } else {
            match super::get().handles.get(handle) {
                Some(Object::Dispatcher(address)) => address,
                Some(_) => {
                    eprintln!(
                        "error: ObReferenceObjectByHandle of handle {handle:#010X}, which has no \
                         object in guest memory yet, called from {:#010X}",
                        cx.ctx.lr as u32
                    );
                    std::process::abort();
                }
                None => return status::INVALID_HANDLE,
            }
        };
        if object_type != 0 {
            if THREAD_OBJECT_TYPE.get() != Some(&object_type) {
                eprintln!(
                    "error: ObReferenceObjectByHandle for object type {object_type:#010X}, which \
                     is not supported yet, called from {:#010X}",
                    cx.ctx.lr as u32
                );
                std::process::abort();
            }
            if cx.mem.load_u8(object + header::TYPE) != kind::THREAD {
                return status::OBJECT_TYPE_MISMATCH;
            }
        }
        if object_ptr != 0 {
            cx.mem.store_u32(object_ptr, object);
        }
        status::SUCCESS
    }

    /// Drops a reference `ObReferenceObjectByHandle` took: nothing to do, as
    /// it counts none.
    fn ObDereferenceObject(cx, object: u32) {}

    /// Creates a mutant (a mutex), owned by the caller if `initial_owner`,
    /// and stores its handle at `handle_ptr`.
    fn NtCreateMutant(cx, handle_ptr: u32, object_attributes: u32, initial_owner: bool) -> u32 {
        refuse_named(cx, "NtCreateMutant", object_attributes);
        let kernel = super::get();
        let Ok(object) = kernel.system.alloc(cx.mem, mutant::SIZE, 0) else {
            return status::NO_MEMORY;
        };
        init_header(cx.mem, object, kind::MUTANT, mutant::SIZE, if initial_owner { 0 } else { 1 });
        let list_entry = object + mutant::LIST_ENTRY;
        cx.mem.store_u32(list_entry, list_entry);
        cx.mem.store_u32(list_entry + 4, list_entry);
        if initial_owner {
            // The console also links an owned mutant into its owner's list,
            // to abandon it if the thread exits holding it; nothing reads
            // that list here yet.
            let owner = super::thread::current_kthread(cx.mem, cx.ctx);
            cx.mem.store_u32(object + mutant::OWNER, owner);
        }
        let handle = kernel.handles.insert(Object::Dispatcher(object));
        cx.mem.store_u32(handle_ptr, handle);
        status::SUCCESS
    }

    /// Creates an event, notification (`event_type` 0, stays signalled) or
    /// synchronization (1, auto-reset), and stores its handle.
    fn NtCreateEvent(cx, handle_ptr: u32, object_attributes: u32, event_type: u32, initial_state: bool) -> u32 {
        refuse_named(cx, "NtCreateEvent", object_attributes);
        let event_kind = match event_type {
            0 => kind::NOTIFICATION_EVENT,
            1 => kind::SYNCHRONIZATION_EVENT,
            _ => return status::INVALID_PARAMETER,
        };
        let kernel = super::get();
        let Ok(object) = kernel.system.alloc(cx.mem, header::SIZE, 0) else {
            return status::NO_MEMORY;
        };
        init_header(cx.mem, object, event_kind, header::SIZE, initial_state as i32);
        let handle = kernel.handles.insert(Object::Dispatcher(object));
        cx.mem.store_u32(handle_ptr, handle);
        status::SUCCESS
    }

    /// Creates a semaphore with a count of `initial_count`, at most
    /// `maximum_count`, and stores its handle.
    fn NtCreateSemaphore(cx, handle_ptr: u32, object_attributes: u32, initial_count: i32, maximum_count: i32) -> u32 {
        refuse_named(cx, "NtCreateSemaphore", object_attributes);
        if maximum_count <= 0 || initial_count < 0 || initial_count > maximum_count {
            return status::INVALID_PARAMETER;
        }
        let kernel = super::get();
        let Ok(object) = kernel.system.alloc(cx.mem, semaphore::SIZE, 0) else {
            return status::NO_MEMORY;
        };
        init_header(cx.mem, object, kind::SEMAPHORE, semaphore::SIZE, initial_count);
        cx.mem.store_u32(object + semaphore::LIMIT, maximum_count as u32);
        let handle = kernel.handles.insert(Object::Dispatcher(object));
        cx.mem.store_u32(handle_ptr, handle);
        status::SUCCESS
    }
}
