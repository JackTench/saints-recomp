//! The host gamepad, through SDL, as the game's first controller
//! ([`crate::input`]). The first gamepad plugged in is used; when it goes,
//! the next one still connected takes its place. With none, the controller
//! is idle.

use std::time::{Duration, Instant};

use sdl3::GamepadSubsystem;
use sdl3::event::Event;
use sdl3::gamepad::{Axis, Button, Gamepad};
use sdl3::joystick::JoystickId;

use crate::input::{self, Rumble, buttons};

/// How long SDL keeps a rumble going; it caps any longer one at about 65
/// seconds. The console's runs until the game changes it, so a rumble still
/// wanted is set again before this runs out.
const RUMBLE_DURATION_MS: u32 = 60_000;
const RUMBLE_REFRESH: Duration = Duration::from_secs(30);

/// Each SDL button with the console's bit for it. The guide button is left
/// out: on the console it opens the system's menu, not the game's.
const BUTTONS: [(Button, u16); 14] = [
    (Button::DPadUp, buttons::DPAD_UP),
    (Button::DPadDown, buttons::DPAD_DOWN),
    (Button::DPadLeft, buttons::DPAD_LEFT),
    (Button::DPadRight, buttons::DPAD_RIGHT),
    (Button::Start, buttons::START),
    (Button::Back, buttons::BACK),
    (Button::LeftStick, buttons::LEFT_THUMB),
    (Button::RightStick, buttons::RIGHT_THUMB),
    (Button::LeftShoulder, buttons::LEFT_SHOULDER),
    (Button::RightShoulder, buttons::RIGHT_SHOULDER),
    // SDL names the face buttons by position, in the Xbox layout.
    (Button::South, buttons::A),
    (Button::East, buttons::B),
    (Button::West, buttons::X),
    (Button::North, buttons::Y),
];

pub struct Gamepads {
    subsystem: GamepadSubsystem,
    open: Option<Open>,
}

struct Open {
    id: JoystickId,
    gamepad: Gamepad,
    /// The rumble last set on it, and when.
    rumble: Rumble,
    rumble_set: Instant,
}

impl Gamepads {
    pub fn new(subsystem: GamepadSubsystem) -> Gamepads {
        // SDL also announces the gamepads already plugged in, with
        // `GamepadAdded`, but opening one now saves waiting for it.
        let mut gamepads = Gamepads {
            subsystem,
            open: None,
        };
        gamepads.open_any();
        gamepads
    }

    /// Opens a gamepad that is plugged in, if there is one.
    fn open_any(&mut self) {
        let ids = self.subsystem.gamepads().unwrap_or_default();
        for id in ids {
            if self.open_id(id) {
                break;
            }
        }
    }

    /// Opens gamepad `id`; false if SDL cannot.
    fn open_id(&mut self, id: JoystickId) -> bool {
        match self.subsystem.open(id) {
            Ok(gamepad) => {
                let name = gamepad.name().unwrap_or_else(|| "a gamepad".to_owned());
                println!("Controller: {name}");
                self.open = Some(Open {
                    id,
                    gamepad,
                    rumble: Rumble::default(),
                    rumble_set: Instant::now(),
                });
                true
            }
            Err(err) => {
                eprintln!("warning: input: opening a gamepad: {err}");
                false
            }
        }
    }

    /// Follows gamepads being plugged in and out.
    pub fn handle(&mut self, event: &Event) {
        match *event {
            Event::GamepadAdded { which, .. } if self.open.is_none() => {
                self.open_id(which);
            }
            Event::GamepadRemoved { which, .. }
                if self.open.as_ref().is_some_and(|open| open.id == which) =>
            {
                println!("Controller disconnected.");
                self.open = None;
                self.open_any();
            }
            _ => {}
        }
    }

    /// Hands the game's rumble to the gamepad, and returns the gamepad's
    /// state (idle with none). Called after every round of events.
    pub fn update(&mut self) -> input::Gamepad {
        let Some(open) = &mut self.open else {
            return input::Gamepad::default();
        };
        let state = read(&open.gamepad);

        let rumble = input::rumble();
        let wanted = rumble != Rumble::default();
        if rumble != open.rumble || (wanted && open.rumble_set.elapsed() >= RUMBLE_REFRESH) {
            // Not every gamepad can rumble; that is not worth a warning.
            let _ = open
                .gamepad
                .set_rumble(rumble.low, rumble.high, RUMBLE_DURATION_MS);
            open.rumble = rumble;
            open.rumble_set = Instant::now();
        }
        state
    }
}

/// The gamepad's state, as the console reports it.
fn read(gamepad: &Gamepad) -> input::Gamepad {
    let buttons = BUTTONS
        .iter()
        .filter(|&&(button, _)| gamepad.button(button))
        .fold(0, |held, &(_, bit)| held | bit);
    input::Gamepad {
        buttons,
        left_trigger: input::trigger(gamepad.axis(Axis::TriggerLeft)),
        right_trigger: input::trigger(gamepad.axis(Axis::TriggerRight)),
        left_x: gamepad.axis(Axis::LeftX),
        left_y: input::stick_y(gamepad.axis(Axis::LeftY)),
        right_x: gamepad.axis(Axis::RightX),
        right_y: input::stick_y(gamepad.axis(Axis::RightY)),
    }
}
