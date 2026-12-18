//! The game's window, through SDL, and the renderer that draws in it
//! ([`crate::render`]). It runs on the process's main thread, where SDL wants
//! its event loop; the game's threads run on their own, and only hand frames
//! over (see [`crate::render::frames`]). The host gamepad is read here too,
//! for the same reason ([`gamepad`]), along with the keyboard and mouse that
//! stand in for it ([`keyboard`]).

mod gamepad;
mod keyboard;

use std::io;
use std::thread::JoinHandle;
use std::time::Duration;

use sdl3::event::{Event, WindowEvent};

use crate::config;
use crate::render::{Renderer, frames};

/// How long the event loop waits for an event before checking for a frame
/// anyway. Frames wake it themselves; this is in case a wake is lost.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

fn sdl_error(what: &str, err: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {err}"))
}

/// Opens the window and runs its event loop until the window is closed,
/// which ends the program, or `game` (the game's main thread) finishes.
/// `vulkan_validation` turns on Vulkan's validation layer.
pub fn run(game: &JoinHandle<()>, vulkan_validation: bool) -> io::Result<()> {
    let config = config::get();
    let sdl = sdl3::init().map_err(|err| sdl_error("starting SDL", err))?;
    let video = sdl
        .video()
        .map_err(|err| sdl_error("starting SDL's video", err))?;
    let event_subsystem = sdl
        .event()
        .map_err(|err| sdl_error("starting SDL's events", err))?;
    let mut builder = video.window(
        &config.window_title,
        config.window_width,
        config.window_height,
    );
    builder.position_centered();
    if config.window_resizable {
        builder.resizable();
    }
    // The Vulkan flag has SDL load the Vulkan library, which fails here if
    // there is none.
    let window = builder
        .vulkan()
        .build()
        .map_err(|err| sdl_error("opening the window for Vulkan", err))?;
    let mut renderer = Renderer::new(&window, vulkan_validation)?;
    // There is something to draw the game's frames now.
    crate::d3d::capture::enable();
    // Without gamepads the game still runs, with its controller idle.
    let mut gamepads = match sdl.gamepad() {
        Ok(subsystem) => Some(gamepad::Gamepads::new(subsystem)),
        Err(err) => {
            eprintln!("warning: starting SDL's gamepads: {err}; the controller will be idle");
            None
        }
    };
    let mut events = sdl
        .event_pump()
        .map_err(|err| sdl_error("reading SDL's events", err))?;

    // A frame from the game wakes the loop with an event of its own type;
    // SDL's event queue is safe to push to from any thread.
    // SAFETY: registering an event type has no preconditions; it is unsafe
    // in the crate only because its number must then be used correctly.
    let wake_type = unsafe { event_subsystem.register_event() }
        .map_err(|err| sdl_error("registering SDL's frame event", err))?;
    let sender = event_subsystem.event_sender();
    frames::set_waker(move || {
        let wake = Event::User {
            timestamp: 0,
            window_id: 0,
            type_: wake_type,
            code: 0,
            data1: std::ptr::null_mut(),
            data2: std::ptr::null_mut(),
        };
        // Only fails if the queue is full, when the loop is awake anyway.
        let _ = sender.push_event(wake);
    });

    // The last frame shown, to show again when the window needs repainting
    // while the game sends none.
    let mut last = None;
    // The controller state last handed to the game. It is only handed over
    // when it changes, so a state set elsewhere (as by a debugging thread)
    // stays until the player does something.
    let mut sent = crate::input::Gamepad::default();
    while !game.is_finished() {
        let mut redraw = false;
        if let Some(event) = events.wait_event_timeout(FRAME_INTERVAL) {
            for event in std::iter::once(event).chain(events.poll_iter()) {
                if let Some(gamepads) = &mut gamepads {
                    gamepads.handle(&event);
                }
                match event {
                    Event::Quit { .. } => {
                        println!("The window was closed.");
                        drop(renderer);
                        // The game's threads cannot be stopped cleanly: end
                        // the process with them.
                        std::process::exit(0);
                    }
                    // A fixed-size window can still change size: a
                    // window manager may tile it anyway, or the display's
                    // scale may change.
                    Event::Window { win_event, .. } => match win_event {
                        WindowEvent::PixelSizeChanged(..)
                        | WindowEvent::Restored
                        | WindowEvent::Maximized => {
                            renderer.resized();
                            redraw = true;
                        }
                        WindowEvent::Exposed => redraw = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        let pad = match &mut gamepads {
            Some(gamepads) => gamepads.update(),
            None => crate::input::Gamepad::default(),
        };
        let keys = keyboard::read(&events.keyboard_state(), &events.mouse_state());
        let state = keyboard::merge(pad, keys);
        if state != sent {
            crate::input::set_gamepad(state);
            sent = state;
        }
        if let Some(frame) = frames::take() {
            last = Some(frame);
            redraw = true;
        }
        if redraw
            && let Some(frame) = &last
            && !window.is_minimized()
        {
            renderer.present(frame, &window)?;
        }
    }
    Ok(())
}
