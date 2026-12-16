//! The console's configuration (XConfig), as the game reads it, and XAM's
//! view of it.
//!
//! Only the settings the game asks for are answered: from the user's config
//! where they have a choice, otherwise with Xenia's values. Any other setting
//! stops the program, so a new one is seen and chosen, not guessed.

use super::abi::imports;
use super::status;
use crate::config;

/// `XCONFIG_USER_CATEGORY`.
const USER_CATEGORY: u16 = 3;
/// `XCONFIG_USER_LANGUAGE`, in the user category.
const USER_LANGUAGE: u16 = 0x09;
/// `XCONFIG_USER_VIDEO_FLAGS`, in the user category.
const USER_VIDEO_FLAGS: u16 = 0x0A;
/// The video flag for a widescreen display.
const VIDEO_FLAG_WIDESCREEN: u32 = 0x0004_0000;

/// The value of a setting, as big-endian bytes.
fn setting(category: u16, setting: u16) -> Option<Vec<u8>> {
    match (category, setting) {
        (USER_CATEGORY, USER_LANGUAGE) => {
            Some((config::get().language as u32).to_be_bytes().to_vec())
        }
        (USER_CATEGORY, USER_VIDEO_FLAGS) => Some(VIDEO_FLAG_WIDESCREEN.to_be_bytes().to_vec()),
        _ => None,
    }
}

imports! {
    /// Copies a setting into `buffer` (if not null) and stores its size at
    /// `required_size_ptr` (if not null).
    fn ExGetXConfigSetting(
        cx,
        category: u16,
        setting_id: u16,
        buffer: u32,
        buffer_size: u16,
        required_size_ptr: u32,
    ) -> u32 {
        let Some(value) = setting(category, setting_id) else {
            eprintln!(
                "error: ExGetXConfigSetting of category {category}, setting {setting_id:#X}, \
                 which is not supported yet, called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        };
        if required_size_ptr != 0 {
            cx.mem.store_u16(required_size_ptr, value.len() as u16);
        }
        if buffer != 0 {
            if (buffer_size as usize) < value.len() {
                return status::BUFFER_TOO_SMALL;
            }
            cx.mem.write_bytes(buffer, &value);
        }
        status::SUCCESS
    }

    /// The console's region (`XC_GAME_REGION_*`), from the user's config.
    fn XGetGameRegion(cx) -> u32 {
        config::get().region as u32
    }

    /// The system (dashboard) version: 0, as Xenia answers. On 0x200A3200
    /// or later the game looks up an export that only newer XAMs have
    /// (`xam.xex` ordinal 0x24, through `XexGetProcedureAddress`); an old
    /// version keeps it off that path.
    fn XamGetSystemVersion(cx) -> u32 {
        0
    }
}
