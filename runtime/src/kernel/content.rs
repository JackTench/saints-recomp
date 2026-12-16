//! XAM content: packages on the console's storage devices, by type (saved
//! games, marketplace downloads, publisher content). No content packages
//! are installed, so every listing is empty.

use std::sync::Arc;

use super::abi::imports;
use super::enumerator::Enumerator;
use super::handles::Object;
use super::status::error;

/// `XCONTENT_DATA`: device ID, content type, display name (128 UTF-16
/// characters) and file name (42 bytes), as Xenia sizes it.
const CONTENT_DATA_SIZE: u32 = 0x134;

imports! {
    /// Makes an enumerator over the content of `content_type`
    /// (`XCONTENTTYPE_*`; the game asks for marketplace downloads, 2) of
    /// controller `user_index`'s player on device `device_id` (0 for any),
    /// handing out `items_per_call` items a call. Stores the buffer size a
    /// call needs at `buffer_size_ptr` and the handle at `handle_ptr`. The
    /// list is empty: nothing is installed, on any device.
    fn XamContentCreateEnumerator(
        cx,
        user_index: u32,
        device_id: u32,
        content_type: u32,
        content_flags: u32,
        items_per_call: u32,
        buffer_size_ptr: u32,
        handle_ptr: u32,
    ) -> u32 {
        if handle_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        let enumerator = Enumerator::empty(CONTENT_DATA_SIZE, items_per_call);
        if buffer_size_ptr != 0 {
            cx.mem.store_u32(buffer_size_ptr, enumerator.buffer_size());
        }
        let handle = super::get().handles.insert(Object::Enumerator(Arc::new(enumerator)));
        cx.mem.store_u32(handle_ptr, handle);
        error::SUCCESS
    }
}
