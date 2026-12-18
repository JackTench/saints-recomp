//! A quick keyboard and mouse stand-in for the controller, merged with the
//! host gamepad's state ([`super::gamepad`]). The mapping is fixed:
//!
//! | Keys            | Controller        |
//! |-----------------|-------------------|
//! | W A S D         | left stick        |
//! | I J K L         | right stick       |
//! | arrow keys      | d-pad             |
//! | Space           | A                 |
//! | Escape, Bksp    | B                 |
//! | E               | X                 |
//! | F               | Y                 |
//! | Q / R           | left / right shoulder |
//! | right / left click, Left Shift / Left Ctrl | left / right trigger |
//! | C / V           | left / right stick click |
//! | Enter           | Start             |
//! | Tab             | Back              |

use sdl3::keyboard::{KeyboardState, Scancode};
use sdl3::mouse::MouseState;

use crate::input::{self, buttons};

const BUTTONS: [(Scancode, u16); 15] = [
    (Scancode::Up, buttons::DPAD_UP),
    (Scancode::Down, buttons::DPAD_DOWN),
    (Scancode::Left, buttons::DPAD_LEFT),
    (Scancode::Right, buttons::DPAD_RIGHT),
    (Scancode::Return, buttons::START),
    (Scancode::Tab, buttons::BACK),
    (Scancode::C, buttons::LEFT_THUMB),
    (Scancode::V, buttons::RIGHT_THUMB),
    (Scancode::Q, buttons::LEFT_SHOULDER),
    (Scancode::R, buttons::RIGHT_SHOULDER),
    (Scancode::Space, buttons::A),
    (Scancode::Escape, buttons::B),
    (Scancode::Backspace, buttons::B),
    (Scancode::E, buttons::X),
    (Scancode::F, buttons::Y),
];

/// A stick axis from a pair of keys: fully one way, the other, or centred.
fn axis(keys: &KeyboardState, negative: Scancode, positive: Scancode) -> i16 {
    match (
        keys.is_scancode_pressed(negative),
        keys.is_scancode_pressed(positive),
    ) {
        (true, false) => -32768,
        (false, true) => 32767,
        _ => 0,
    }
}

/// The controller state the keyboard and mouse stand for.
pub fn read(keys: &KeyboardState, mouse: &MouseState) -> input::Gamepad {
    let buttons = BUTTONS
        .iter()
        .filter(|&&(key, _)| keys.is_scancode_pressed(key))
        .fold(0, |held, &(_, bit)| held | bit);
    let trigger = |held: bool| if held { 255 } else { 0 };
    input::Gamepad {
        buttons,
        left_trigger: trigger(mouse.right() || keys.is_scancode_pressed(Scancode::LShift)),
        right_trigger: trigger(mouse.left() || keys.is_scancode_pressed(Scancode::LCtrl)),
        left_x: axis(keys, Scancode::A, Scancode::D),
        left_y: axis(keys, Scancode::S, Scancode::W),
        right_x: axis(keys, Scancode::J, Scancode::L),
        right_y: axis(keys, Scancode::K, Scancode::I),
    }
}

/// Two controller states as one: buttons held on either, the triggers
/// pressed further, and each stick from whichever is moved (the keyboard
/// first).
pub fn merge(pad: input::Gamepad, keys: input::Gamepad) -> input::Gamepad {
    let stick = |pad: (i16, i16), keys: (i16, i16)| if keys != (0, 0) { keys } else { pad };
    let (left_x, left_y) = stick((pad.left_x, pad.left_y), (keys.left_x, keys.left_y));
    let (right_x, right_y) = stick((pad.right_x, pad.right_y), (keys.right_x, keys.right_y));
    input::Gamepad {
        buttons: pad.buttons | keys.buttons,
        left_trigger: pad.left_trigger.max(keys.left_trigger),
        right_trigger: pad.right_trigger.max(keys.right_trigger),
        left_x,
        left_y,
        right_x,
        right_y,
    }
}
