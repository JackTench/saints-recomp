//! XAM enumerators: handles the game reads a list through, a batch of
//! fixed-size items at a time, with `XamEnumerate`. XAM makes one for
//! content (DLC, saves), achievements, stats and so on; the list is fixed
//! when the enumerator is made.

use std::ops::Range;
use std::sync::Mutex;

use super::abi::imports;
use super::handles::Object;
use super::overlapped;
use super::status::error;
use crate::memory::GuestMemory;

/// What an enumerator lists, and how a call's items are written to the
/// game's buffer.
pub trait Items: Send + Sync {
    fn len(&self) -> usize;

    /// Writes items `range` to `buffer`, which has room for `item_size`
    /// bytes for each.
    fn write(&self, mem: &GuestMemory, buffer: u32, item_size: u32, range: Range<usize>);
}

/// Items that are fixed blocks of bytes, copied one after another.
impl Items for Vec<Vec<u8>> {
    fn len(&self) -> usize {
        self.len()
    }

    fn write(&self, mem: &GuestMemory, buffer: u32, item_size: u32, range: Range<usize>) {
        for (i, item) in self[range].iter().enumerate() {
            mem.write_bytes(buffer + i as u32 * item_size, item);
        }
    }
}

/// An enumerator's list, and how it is handed out.
pub struct Enumerator {
    /// Bytes each item takes in the game's buffer.
    pub item_size: u32,
    /// Most items one `XamEnumerate` call returns.
    pub items_per_call: u32,
    pub items: Box<dyn Items>,
    /// The next item to hand out.
    next: Mutex<usize>,
}

impl Enumerator {
    pub fn new(item_size: u32, items_per_call: u32, items: impl Items + 'static) -> Enumerator {
        Enumerator {
            item_size,
            items_per_call,
            items: Box::new(items),
            next: Mutex::new(0),
        }
    }

    /// An enumerator with nothing to list.
    pub fn empty(item_size: u32, items_per_call: u32) -> Enumerator {
        Enumerator::new(item_size, items_per_call, Vec::<Vec<u8>>::new())
    }

    /// The buffer size the game needs for one call's items.
    pub fn buffer_size(&self) -> u32 {
        self.item_size * self.items_per_call
    }
}

imports! {
    /// Copies the enumerator's next items into `buffer` (`buffer_size`
    /// bytes): as many as fit, up to its items per call. Stores how many at
    /// `items_returned_ptr`, or, with an overlapped block, as the block's
    /// length. Once every item has been handed out it returns
    /// `ERROR_NO_MORE_FILES`, with 0 items.
    fn XamEnumerate(
        cx,
        handle: u32,
        flags: u32,
        buffer: u32,
        buffer_size: u32,
        items_returned_ptr: u32,
        overlapped: u32,
    ) -> u32 {
        const NAME: &str = "XamEnumerate";
        let Some(Object::Enumerator(enumerator)) = super::get().handles.get(handle) else {
            return error::INVALID_HANDLE;
        };
        let fit = buffer_size.checked_div(enumerator.item_size).unwrap_or(0);
        let mut next = enumerator.next.lock().unwrap();
        let remaining = enumerator.items.len() - *next;
        let (result, count) = if remaining == 0 {
            (error::NO_MORE_FILES, 0)
        } else if fit == 0 {
            (error::INSUFFICIENT_BUFFER, 0)
        } else {
            let count = remaining.min(fit.min(enumerator.items_per_call) as usize);
            enumerator
                .items
                .write(cx.mem, buffer, enumerator.item_size, *next..*next + count);
            *next += count;
            (error::SUCCESS, count as u32)
        };
        drop(next);
        if overlapped != 0 {
            return overlapped::complete_with_length(cx, NAME, overlapped, result, count);
        }
        if items_returned_ptr != 0 {
            cx.mem.store_u32(items_returned_ptr, count);
        }
        result
    }
}
