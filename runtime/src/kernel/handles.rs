//! The handle table: what each handle the game holds refers to.
//!
//! Handles are opaque to the game; these are multiples of 4 from
//! [`FIRST_HANDLE`], like the console's, so a null or small value is never
//! mistaken for one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::abi::imports;
use super::enumerator::Enumerator;
use super::file::File;
use super::status;

const FIRST_HANDLE: u32 = 0xF800_0004;

/// What a handle refers to.
#[derive(Clone)]
pub enum Object {
    /// A dispatcher object (mutant, event, ...) laid out in guest memory, at
    /// this address, where Ke* calls work on it.
    Dispatcher(u32),
    /// An open file or directory.
    File(Arc<File>),
    /// A listener for XAM's notifications (see [`super::notify`]). Waiting
    /// on its handle waits on the dispatcher event at this address, which
    /// is signalled while notifications are queued.
    NotifyListener(u32),
    /// A list the game reads with `XamEnumerate` (see [`super::enumerator`]).
    #[allow(dead_code, reason = "read by XamEnumerate, not written yet")]
    Enumerator(Arc<Enumerator>),
}

pub struct Handles {
    table: Mutex<Table>,
}

struct Table {
    objects: HashMap<u32, Object>,
    next: u32,
}

impl Handles {
    pub fn new() -> Handles {
        Handles {
            table: Mutex::new(Table {
                objects: HashMap::new(),
                next: FIRST_HANDLE,
            }),
        }
    }

    /// Gives `object` a new handle.
    pub fn insert(&self, object: Object) -> u32 {
        let mut table = self.table.lock().unwrap();
        let mut handle = table.next;
        while table.objects.contains_key(&handle) {
            handle = handle.wrapping_add(4).max(FIRST_HANDLE);
        }
        table.next = handle.wrapping_add(4).max(FIRST_HANDLE);
        table.objects.insert(handle, object);
        handle
    }

    pub fn get(&self, handle: u32) -> Option<Object> {
        self.table.lock().unwrap().objects.get(&handle).cloned()
    }

    /// Takes `handle` out of the table; the object goes when nothing else
    /// holds it.
    pub fn remove(&self, handle: u32) -> Option<Object> {
        self.table.lock().unwrap().objects.remove(&handle)
    }
}

imports! {
    /// Closes a handle. The object goes once nothing else holds it; a
    /// dispatcher object's guest memory is never reused, as Ke* calls may
    /// still hold its address.
    fn NtClose(cx, handle: u32) -> u32 {
        match super::get().handles.remove(handle) {
            Some(_) => status::SUCCESS,
            None => status::INVALID_HANDLE,
        }
    }
}
