//! The controller, handed between the window thread, which reads the host's
//! gamepad through SDL, and the game's threads, which ask XAM for its state
//! and set its rumble (`XamInputGetState`, `XamInputSetState`).
//!
//! Both sides only swap values under a lock, so neither waits on the other.
//! The state is the console's `XINPUT_GAMEPAD`, ready to be written to guest
//! memory; converting from SDL is the window's job, with the helpers here.

use std::sync::Mutex;

/// `XINPUT_GAMEPAD`: what the controller reports, as the console has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gamepad {
    /// The buttons held, from [`buttons`].
    pub buttons: u16,
    /// 0 (released) to 255 (fully pressed).
    pub left_trigger: u8,
    pub right_trigger: u8,
    /// -32768 to 32767, with up and right positive.
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

/// `XINPUT_GAMEPAD_*`: the bits of [`Gamepad::buttons`].
pub mod buttons {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// The rumble motors' speeds, as `XINPUT_VIBRATION` gives them: the left
/// motor is the low-frequency one, the right the high-frequency one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rumble {
    pub low: u16,
    pub high: u16,
}

struct Shared {
    gamepad: Gamepad,
    /// Changes whenever `gamepad` does: games skip a state whose packet
    /// number they have seen.
    packet_number: u32,
    rumble: Rumble,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    gamepad: Gamepad {
        buttons: 0,
        left_trigger: 0,
        right_trigger: 0,
        left_x: 0,
        left_y: 0,
        right_x: 0,
        right_y: 0,
    },
    packet_number: 0,
    rumble: Rumble { low: 0, high: 0 },
});

/// Sets what the controller reports, moving the packet number on if it
/// changed. The window calls it with an idle state when the host gamepad
/// goes away, so nothing stays held.
pub fn set_gamepad(gamepad: Gamepad) {
    let mut shared = SHARED.lock().unwrap();
    if shared.gamepad != gamepad {
        shared.gamepad = gamepad;
        shared.packet_number = shared.packet_number.wrapping_add(1);
    }
}

/// What the controller reports, and its packet number.
pub fn gamepad() -> (u32, Gamepad) {
    let shared = SHARED.lock().unwrap();
    (shared.packet_number, shared.gamepad)
}

/// Sets the rumble the game asks for; the window passes it on to the host
/// gamepad.
pub fn set_rumble(rumble: Rumble) {
    SHARED.lock().unwrap().rumble = rumble;
}

/// The rumble the game asked for last.
pub fn rumble() -> Rumble {
    SHARED.lock().unwrap().rumble
}

/// A trigger, from SDL's 0 to 32767 to the console's 0 to 255, rounded.
pub fn trigger(value: i16) -> u8 {
    ((i32::from(value.max(0)) * 255 + 16383) / 32767) as u8
}

/// A stick's vertical axis, from SDL's (down positive) to the console's (up
/// positive). Fully up, -32768, becomes 32767, as far as it goes.
pub fn stick_y(value: i16) -> i16 {
    value.saturating_neg()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_scale_to_a_byte() {
        assert_eq!(trigger(0), 0);
        assert_eq!(trigger(32767), 255);
        assert_eq!(trigger(16384), 128);
        // SDL never reports less than 0 for a trigger, but would be idle.
        assert_eq!(trigger(-5), 0);
    }

    #[test]
    fn stick_y_flips_without_overflow() {
        assert_eq!(stick_y(0), 0);
        assert_eq!(stick_y(-32768), 32767);
        assert_eq!(stick_y(32767), -32767);
        assert_eq!(stick_y(100), -100);
    }

    #[test]
    fn the_packet_number_moves_only_on_a_change() {
        // The state is shared by the whole process, so this test is the only
        // one that changes it.
        let (start, _) = gamepad();
        let pressed = Gamepad {
            buttons: buttons::START,
            ..Gamepad::default()
        };
        set_gamepad(pressed);
        set_gamepad(pressed);
        assert_eq!(gamepad(), (start.wrapping_add(1), pressed));
        set_gamepad(Gamepad::default());
        assert_eq!(gamepad(), (start.wrapping_add(2), Gamepad::default()));
    }
}
