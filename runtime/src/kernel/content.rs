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

/// The hard drive, as `XamContentGetDeviceData` describes it: its type
/// (`XCONTENTDEVICETYPE_HDD`), sizes and name. The sizes are Xenia's, a
/// 20 GiB drive with 3 GiB free.
mod hdd {
    pub const DEVICE_TYPE: u32 = 1;
    const GIB: u64 = 1 << 30;
    pub const TOTAL_BYTES: u64 = 20 * GIB;
    pub const FREE_BYTES: u64 = 3 * GIB;
    pub const NAME: &str = "Hard Drive";
}

/// `XCONTENT_DEVICE_DATA`: device ID and type (u32), total and free bytes
/// (u64), then the name, 28 UTF-16 characters.
mod device_data {
    pub const SIZE: u32 = 0x50;
    pub const DEVICE_ID: u32 = 0x00;
    pub const DEVICE_TYPE: u32 = 0x04;
    pub const TOTAL_BYTES: u32 = 0x08;
    pub const FREE_BYTES: u32 = 0x10;
    pub const NAME: u32 = 0x18;
    pub const NAME_CHARS: usize = 28;
}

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

    /// Describes storage device `device_id` in the `XCONTENT_DEVICE_DATA` at
    /// `device_data_ptr`: the hard drive, the only one.
    fn XamContentGetDeviceData(cx, device_id: u32, device_data_ptr: u32) -> u32 {
        if device_id != DEVICE_ID_HDD {
            return error::DEVICE_NOT_CONNECTED;
        }
        if device_data_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        let mem = cx.mem;
        mem.fill(device_data_ptr, device_data::SIZE, 0);
        mem.store_u32(device_data_ptr + device_data::DEVICE_ID, device_id);
        mem.store_u32(device_data_ptr + device_data::DEVICE_TYPE, hdd::DEVICE_TYPE);
        mem.store_u64(device_data_ptr + device_data::TOTAL_BYTES, hdd::TOTAL_BYTES);
        mem.store_u64(device_data_ptr + device_data::FREE_BYTES, hdd::FREE_BYTES);
        // The rest of the name, past its null, is already zero.
        let name = hdd::NAME.encode_utf16().take(device_data::NAME_CHARS - 1);
        for (i, unit) in name.enumerate() {
            mem.store_u16(device_data_ptr + device_data::NAME + 2 * i as u32, unit);
        }
        error::SUCCESS
    }
}
