//! Kernel objects the game creates through Nt* calls: dispatcher objects laid
//! out in guest memory, as the console's kernel lays them out, so that Ke*
//! calls (which take the object's address) can work on them too.
//!
//! The game holds them by handle (see [`super::handles`]).

use super::abi::{Cx, imports};
use super::handles::Object;
use super::status;
use crate::memory::GuestMemory;

/// `DISPATCHER_HEADER`, at the start of every waitable object.
mod header {
    /// u8: the object type.
    pub const TYPE: u32 = 0x00;
    /// u8: the object's size in 32-bit words.
    pub const SIZE_WORDS: u32 = 0x02;
    /// i32: above zero when signalled.
    pub const SIGNAL_STATE: u32 = 0x04;
    /// `LIST_ENTRY` of waiting threads, pointing at itself when empty.
    pub const WAIT_LIST: u32 = 0x08;
}

/// Dispatcher object type of a mutant.
const MUTANT_OBJECT: u8 = 2;

/// `KMUTANT`: a dispatcher header, then these. Its signal state is 1 when
/// free, else 1 minus the owner's recursion count.
mod mutant {
    pub const SIZE: u32 = 0x20;
    /// `LIST_ENTRY` in the owning thread's list of mutants.
    pub const LIST_ENTRY: u32 = 0x10;
    /// The owner's KTHREAD, or 0.
    pub const OWNER: u32 = 0x18;
}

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

/// Fills in the dispatcher header of an object of `size` bytes at `address`.
fn init_header(cx: &Cx, address: u32, kind: u8, size: u32, signal_state: i32) {
    cx.mem.fill(address, size, 0);
    cx.mem.store_u8(address + header::TYPE, kind);
    cx.mem
        .store_u8(address + header::SIZE_WORDS, (size / 4) as u8);
    cx.mem
        .store_u32(address + header::SIGNAL_STATE, signal_state as u32);
    let wait_list = address + header::WAIT_LIST;
    cx.mem.store_u32(wait_list, wait_list);
    cx.mem.store_u32(wait_list + 4, wait_list);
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
    /// Creates a mutant (a mutex), owned by the caller if `initial_owner`,
    /// and stores its handle at `handle_ptr`.
    fn NtCreateMutant(cx, handle_ptr: u32, object_attributes: u32, initial_owner: bool) -> u32 {
        refuse_named(cx, "NtCreateMutant", object_attributes);
        let kernel = super::get();
        let Ok(object) = kernel.system.alloc(cx.mem, mutant::SIZE, 0) else {
            return status::NO_MEMORY;
        };
        init_header(cx, object, MUTANT_OBJECT, mutant::SIZE, if initial_owner { 0 } else { 1 });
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
}
