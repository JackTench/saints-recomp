//! XAM enumerators: handles the game reads a list through, a batch of
//! fixed-size items at a time, with `XamEnumerate`. XAM makes one for
//! content (DLC, saves), achievements, stats and so on; the list is fixed
//! when the enumerator is made.

use std::sync::Mutex;

use super::abi::imports;
use super::handles::Object;
use super::overlapped;
use super::status::error;

/// An enumerator's list, and how it is handed out.
pub struct Enumerator {
    /// Bytes each item takes in the game's buffer.
    pub item_size: u32,
    /// Most items one `XamEnumerate` call returns.
    pub items_per_call: u32,
    /// The items, each `item_size` bytes as the game reads them.
    pub items: Vec<Vec<u8>>,
    /// The next item to hand out.
    next: Mutex<usize>,
}

impl Enumerator {
    /// An enumerator with nothing to list.
    pub fn empty(item_size: u32, items_per_call: u32) -> Enumerator {
        Enumerator {
            item_size,
            items_per_call,
            items: Vec::new(),
            next: Mutex::new(0),
        }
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
            for (i, item) in enumerator.items[*next..*next + count].iter().enumerate() {
                cx.mem.write_bytes(buffer + i as u32 * enumerator.item_size, item);
            }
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
