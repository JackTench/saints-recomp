//! XAM content: packages on the console's storage devices, by type (saved
//! games, marketplace downloads, publisher content). No content packages
//! are installed, so every listing is empty. There is one storage device,
//! the hard drive, which every request for a device is given.

use std::sync::Arc;

use super::abi::imports;
use super::enumerator::Enumerator;
use super::handles::Object;
use super::overlapped;
use super::status::error;

/// `XCONTENT_DATA`: device ID, content type, display name (128 UTF-16
/// characters) and file name (42 bytes), as Xenia sizes it.
const CONTENT_DATA_SIZE: u32 = 0x134;

/// The hard drive's device ID, as Xenia numbers its one device.
const DEVICE_ID_HDD: u32 = 1;

/// `XUSER_INDEX_ANY`.
const USER_INDEX_ANY: u32 = 0xFF;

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

    /// Would ask controller `user_index`'s player to choose a storage
    /// device for content of `content_type` (the game asks for saved games,
    /// 1) with `total_requested` bytes free. There is only the hard drive,
    /// so it is chosen without asking, as Xenia does: its ID is stored at
    /// `device_id_ptr` and the request, which must be overlapped, completes
    /// at once.
    fn XamShowDeviceSelectorUI(
        cx,
        user_index: u32,
        content_type: u32,
        content_flags: u32,
        total_requested: u64,
        device_id_ptr: u32,
        overlapped: u32,
    ) -> u32 {
        if overlapped == 0
            || device_id_ptr == 0
            || (user_index >= 4 && user_index != USER_INDEX_ANY)
        {
            return error::INVALID_PARAMETER;
        }
        cx.mem.store_u32(device_id_ptr, DEVICE_ID_HDD);
        overlapped::complete(cx, "XamShowDeviceSelectorUI", overlapped, error::SUCCESS)
    }

    /// Whether storage device `device_id` is connected and ready: the hard
    /// drive is, and there is no other. Answered in the request's
    /// overlapped block if there is one, as Xenia does.
    fn XamContentGetDeviceState(cx, device_id: u32, overlapped: u32) -> u32 {
        let result = if device_id == DEVICE_ID_HDD {
            error::SUCCESS
        } else {
            error::DEVICE_NOT_CONNECTED
        };
        overlapped::finish(cx, "XamContentGetDeviceState", overlapped, result)
    }
}
