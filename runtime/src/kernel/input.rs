//! Controllers, as XAM reports them to the game: one pad, on the first
//! controller, always connected and idle. Nothing is read from the host
//! yet; real input will fill the same state.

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
    pub const SIZE: u32 = 0x10;
    pub const PACKET_NUMBER: u32 = 0x00;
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
    /// null): nothing pressed, sticks centred. Other controllers are not
    /// connected.
    fn XamInputGetState(cx, user_index: u32, flags: u32, state_ptr: u32) -> u32 {
        if !connected(user_index, flags) {
            return error::DEVICE_NOT_CONNECTED;
        }
        if state_ptr != 0 {
            cx.mem.fill(state_ptr, state::SIZE, 0);
            // The state never changes, so neither does its packet number.
            cx.mem.store_u32(state_ptr + state::PACKET_NUMBER, 0);
        }
        error::SUCCESS
    }

    /// Sets the rumble motors of controller `user_index` from the
    /// `XINPUT_VIBRATION` (two u16 motor speeds) at `vibration_ptr`. The
    /// speeds are dropped: there is no host controller yet.
    fn XamInputSetState(cx, user_index: u32, flags: u32, vibration_ptr: u32) -> u32 {
        let _ = cx;
        if !connected(user_index, flags) {
            return error::DEVICE_NOT_CONNECTED;
        }
        if vibration_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        error::SUCCESS
    }
}
