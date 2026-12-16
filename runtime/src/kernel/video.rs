//! Video: what the game is told about the display it renders for.
//!
//! The display is fixed at 1280x720, progressive, widescreen, 60 Hz: the
//! mode the game renders for whatever the host window is, which scales the
//! picture itself.

use super::abi::imports;
use crate::memory::GuestMemory;

/// `X_VIDEO_MODE`, as Xenia lays it out: 32-bit big-endian fields.
mod mode {
    pub const SIZE: u32 = 0x30;
    pub const DISPLAY_WIDTH: u32 = 0x00;
    pub const DISPLAY_HEIGHT: u32 = 0x04;
    pub const IS_INTERLACED: u32 = 0x08;
    pub const IS_WIDESCREEN: u32 = 0x0C;
    pub const IS_HI_DEF: u32 = 0x10;
    /// f32.
    pub const REFRESH_RATE: u32 = 0x14;
    pub const VIDEO_STANDARD: u32 = 0x18;
    /// Two fields of unknown meaning, which Xenia sets to these values.
    pub const UNKNOWN_0X1C: u32 = 0x1C;
    pub const UNKNOWN_0X20: u32 = 0x20;
}

/// `video_standard`: NTSC-M.
const VIDEO_STANDARD_NTSC: u32 = 1;

/// Fills the `X_VIDEO_MODE` at `address` with the fixed display mode.
fn describe_mode(mem: &GuestMemory, address: u32) {
    mem.fill(address, mode::SIZE, 0);
    mem.store_u32(address + mode::DISPLAY_WIDTH, 1280);
    mem.store_u32(address + mode::DISPLAY_HEIGHT, 720);
    mem.store_u32(address + mode::IS_INTERLACED, 0);
    mem.store_u32(address + mode::IS_WIDESCREEN, 1);
    mem.store_u32(address + mode::IS_HI_DEF, 1);
    mem.store_u32(address + mode::REFRESH_RATE, 60.0f32.to_bits());
    mem.store_u32(address + mode::VIDEO_STANDARD, VIDEO_STANDARD_NTSC);
    mem.store_u32(address + mode::UNKNOWN_0X1C, 0x4A);
    mem.store_u32(address + mode::UNKNOWN_0X20, 0x01);
}

imports! {
    /// XAM's view of the display mode: the same as the video driver's.
    fn XGetVideoMode(cx, video_mode: u32) {
        describe_mode(cx.mem, video_mode);
    }
}
