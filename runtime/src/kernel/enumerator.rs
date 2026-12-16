//! XAM enumerators: handles the game reads a list through, a batch of
//! fixed-size items at a time, with `XamEnumerate`. XAM makes one for
//! content (DLC, saves), achievements, stats and so on; the list is fixed
//! when the enumerator is made.

/// An enumerator's list, and how it is handed out.
pub struct Enumerator {
    /// Bytes each item takes in the game's buffer.
    pub item_size: u32,
    /// Most items one `XamEnumerate` call returns.
    pub items_per_call: u32,
    /// The items, each `item_size` bytes as the game reads them.
    #[allow(dead_code, reason = "read by XamEnumerate, not written yet")]
    pub items: Vec<Vec<u8>>,
}

impl Enumerator {
    /// An enumerator with nothing to list.
    pub fn empty(item_size: u32, items_per_call: u32) -> Enumerator {
        Enumerator {
            item_size,
            items_per_call,
            items: Vec::new(),
        }
    }

    /// The buffer size the game needs for one call's items.
    pub fn buffer_size(&self) -> u32 {
        self.item_size * self.items_per_call
    }
}
