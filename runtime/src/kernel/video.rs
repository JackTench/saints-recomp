//! Video: what the game is told about the display it renders for, by XAM
//! and the video driver.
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

/// The fixed display's size.
const DISPLAY_WIDTH: u32 = 1280;
const DISPLAY_HEIGHT: u32 = 720;

/// The video driver's `VdGetCurrentDisplayInformation` block: only the
/// fields Direct3D reads are known, found from the code that copies them
/// into the device next to what `VdQueryVideoMode` gives (16-bit fields).
mod display_information {
    /// At least this big: the last known field ends here.
    pub const SIZE: u32 = 0x58;
    pub const DISPLAY_WIDTH: u32 = 0x48;
    pub const DISPLAY_HEIGHT: u32 = 0x4A;
    /// Stored where the device keeps the display width a second time.
    pub const ACTUAL_DISPLAY_WIDTH: u32 = 0x56;
}

/// Fills the `X_VIDEO_MODE` at `address` with the fixed display mode.
fn describe_mode(mem: &GuestMemory, address: u32) {
    mem.fill(address, mode::SIZE, 0);
    mem.store_u32(address + mode::DISPLAY_WIDTH, DISPLAY_WIDTH);
    mem.store_u32(address + mode::DISPLAY_HEIGHT, DISPLAY_HEIGHT);
    mem.store_u32(address + mode::IS_INTERLACED, 0);
    mem.store_u32(address + mode::IS_WIDESCREEN, 1);
    mem.store_u32(address + mode::IS_HI_DEF, 1);
    mem.store_u32(address + mode::REFRESH_RATE, 60.0f32.to_bits());
    mem.store_u32(address + mode::VIDEO_STANDARD, VIDEO_STANDARD_NTSC);
    mem.store_u32(address + mode::UNKNOWN_0X1C, 0x4A);
    mem.store_u32(address + mode::UNKNOWN_0X20, 0x01);
}

/// `VdGetCurrentDisplayGamma` types: the display's transfer curve.
mod gamma {
    /// BT.709, a TV's curve, with the power below.
    pub const TV: u32 = 2;
    /// The console's default power for it.
    pub const POWER: f32 = 2.222_222_3;
}

/// `VdQueryVideoFlags` bits.
mod video_flags {
    pub const WIDESCREEN: u32 = 0x1;
    /// At least 1024 pixels wide.
    pub const HI_DEF: u32 = 0x2;
    /// At least 1920 pixels wide.
    #[allow(
        dead_code,
        reason = "the fixed mode is 1280 wide; on record for others"
    )]
    pub const FULL_HD: u32 = 0x4;
}

imports! {
    /// XAM's view of the display mode: the same as the video driver's.
    fn XGetVideoMode(cx, video_mode: u32) {
        describe_mode(cx.mem, video_mode);
    }

    fn VdQueryVideoMode(cx, video_mode: u32) {
        describe_mode(cx.mem, video_mode);
    }

    /// Describes the display now: the fixed mode. The other fields (the
    /// front buffer's, the scaler's) are left 0: Direct3D does not use them.
    fn VdGetCurrentDisplayInformation(cx, information: u32) {
        use display_information as info;
        cx.mem.fill(information, info::SIZE, 0);
        cx.mem.store_u16(information + info::DISPLAY_WIDTH, DISPLAY_WIDTH as u16);
        cx.mem.store_u16(information + info::DISPLAY_HEIGHT, DISPLAY_HEIGHT as u16);
        cx.mem.store_u16(information + info::ACTUAL_DISPLAY_WIDTH, DISPLAY_WIDTH as u16);
    }

    /// The display mode as flags, for the fixed mode.
    fn VdQueryVideoFlags(cx) -> u32 {
        video_flags::WIDESCREEN | video_flags::HI_DEF
    }

    /// The display's gamma: a TV's.
    fn VdGetCurrentDisplayGamma(cx, type_ptr: u32, power_ptr: u32) {
        cx.mem.store_u32(type_ptr, gamma::TV);
        cx.mem.store_u32(power_ptr, gamma::POWER.to_bits());
    }
}
