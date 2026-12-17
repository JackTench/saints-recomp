//! Controllers, as XAM reports them to the game: one pad, on the first
//! controller, always connected. The host gamepad drives it when there is
//! one (crate::input); otherwise, as when running headless, it is idle.

use super::abi::imports;
use super::status::error;

/// `XUSER_INDEX_ANY`, in the low byte of a controller index.
const USER_INDEX_ANY: u32 = 0xFF;
/// `XINPUT_FLAG_GAMEPAD`: the caller asks only about gamepads.
const FLAG_GAMEPAD: u32 = 0x1;
/// `XINPUT_FLAG_ANY_USER`.
const FLAG_ANY_USER: u32 = 0x4000_0000;

/// `XINPUT_STATE`: a packet number, which changes when the state does, then
/// `XINPUT_GAMEPAD` (u16 buttons, u8 triggers, i16 thumbsticks).
mod state {
    pub const PACKET_NUMBER: u32 = 0x00;
    pub const BUTTONS: u32 = 0x04;
    pub const LEFT_TRIGGER: u32 = 0x06;
    pub const RIGHT_TRIGGER: u32 = 0x07;
    pub const LEFT_X: u32 = 0x08;
    pub const LEFT_Y: u32 = 0x0A;
    pub const RIGHT_X: u32 = 0x0C;
    pub const RIGHT_Y: u32 = 0x0E;
}

/// `XINPUT_VIBRATION`: the left (low-frequency) motor's speed, then the
/// right (high-frequency) one's.
mod vibration {
    pub const LEFT_MOTOR: u32 = 0x00;
    pub const RIGHT_MOTOR: u32 = 0x02;
}

/// The controller `user_index` and `flags` ask about, if it is the one
/// connected; with `XINPUT_FLAG_GAMEPAD`, other kinds of device are not.
fn connected(user_index: u32, flags: u32) -> bool {
    if flags & 0xFF != 0 && flags & FLAG_GAMEPAD == 0 {
        return false;
    }
    user_index == 0 || user_index & 0xFF == USER_INDEX_ANY || flags & FLAG_ANY_USER != 0
}

imports! {
    /// Stores the state of controller `user_index` at `state_ptr` (if not
    /// null), from the host gamepad. Other controllers are not connected.
    fn XamInputGetState(cx, user_index: u32, flags: u32, state_ptr: u32) -> u32 {
        if !connected(user_index, flags) {
            return error::DEVICE_NOT_CONNECTED;
        }
        if state_ptr != 0 {
            let (packet_number, pad) = crate::input::gamepad();
            let mem = cx.mem;
            mem.store_u32(state_ptr + state::PACKET_NUMBER, packet_number);
            mem.store_u16(state_ptr + state::BUTTONS, pad.buttons);
            mem.store_u8(state_ptr + state::LEFT_TRIGGER, pad.left_trigger);
            mem.store_u8(state_ptr + state::RIGHT_TRIGGER, pad.right_trigger);
            mem.store_u16(state_ptr + state::LEFT_X, pad.left_x as u16);
            mem.store_u16(state_ptr + state::LEFT_Y, pad.left_y as u16);
            mem.store_u16(state_ptr + state::RIGHT_X, pad.right_x as u16);
            mem.store_u16(state_ptr + state::RIGHT_Y, pad.right_y as u16);
        }
        error::SUCCESS
    }

    /// Sets the rumble motors of controller `user_index` from the
    /// `XINPUT_VIBRATION` at `vibration_ptr`, for the host gamepad to play
    /// (with none, they are only kept).
    fn XamInputSetState(cx, user_index: u32, flags: u32, vibration_ptr: u32) -> u32 {
        if !connected(user_index, flags) {
            return error::DEVICE_NOT_CONNECTED;
        }
        if vibration_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        crate::input::set_rumble(crate::input::Rumble {
            low: cx.mem.load_u16(vibration_ptr + vibration::LEFT_MOTOR),
            high: cx.mem.load_u16(vibration_ptr + vibration::RIGHT_MOTOR),
        });
        error::SUCCESS
    }
}
