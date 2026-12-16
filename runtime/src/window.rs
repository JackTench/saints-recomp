//! The game's window, through SDL. It runs on the process's main thread,
//! where SDL wants its event loop; the game's threads run on their own.
//!
//! Nothing is drawn yet: the window is cleared to black each frame.

use std::io;
use std::thread::JoinHandle;
use std::time::Duration;

use sdl3::event::Event;
use sdl3::pixels::Color;

use crate::config;

/// How often the window is redrawn, at most, while no events come.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

fn sdl_error(what: &str, err: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {err}"))
}

/// Opens the window and runs its event loop until the window is closed,
/// which ends the program, or `game` (the game's main thread) finishes.
pub fn run(game: &JoinHandle<()>) -> io::Result<()> {
    let config = config::get();
    let sdl = sdl3::init().map_err(|err| sdl_error("starting SDL", err))?;
    let video = sdl
        .video()
        .map_err(|err| sdl_error("starting SDL's video", err))?;
    let window = video
        .window(
            &config.window_title,
            config.window_width,
            config.window_height,
        )
        .position_centered()
        .build()
        .map_err(|err| sdl_error("opening the window", err))?;
    let mut canvas = window.into_canvas();
    let mut events = sdl
        .event_pump()
        .map_err(|err| sdl_error("reading SDL's events", err))?;

    while !game.is_finished() {
        if let Some(event) = events.wait_event_timeout(FRAME_INTERVAL) {
            for event in std::iter::once(event).chain(events.poll_iter()) {
                if let Event::Quit { .. } = event {
                    println!("The window was closed.");
                    // The game's threads cannot be stopped cleanly: end
                    // the process with them.
                    std::process::exit(0);
                }
            }
        }
        canvas.set_draw_color(Color::BLACK);
        canvas.clear();
        canvas.present();
    }
    Ok(())
}
