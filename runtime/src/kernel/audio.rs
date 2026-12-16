//! The audio driver, as XAudio (the game's statically linked audio library)
//! renders through it: clients register a callback, the driver calls it each
//! time it has room for another frame, and the callback mixes one and hands
//! it over with `XAudioSubmitRenderDriverFrame`. Follows Xenia: up to 8
//! clients, each allowed 64 frames queued, handles `0x4155nnnn`.
//!
//! There is no sound output yet: a guest thread of the runtime's own plays
//! submitted frames at the console's rate, one per 256 samples at 48 kHz,
//! and throws them away, so the game's audio runs as if it were heard.

use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Kernel;
use super::abi::imports;
use super::status;
use super::thread;

/// Clients there can be at once.
const MAX_CLIENTS: usize = 8;
/// Frames a client may have queued: the callback is called this many times
/// at once when it registers, then once per frame played.
const MAX_QUEUED_FRAMES: u32 = 64;
/// How long a frame plays: 256 samples at 48 kHz.
const FRAME_PERIOD: Duration = Duration::from_nanos(256 * 1_000_000_000 / 48_000);
/// How far playback may fall behind before it skips ahead rather than
/// playing the backlog all at once.
const MAX_LAG: Duration = Duration::from_millis(100);

/// Driver handles: this, with the client's index in the low 16 bits.
const HANDLE_BASE: u32 = 0x4155_0000;
/// The worker thread's guest stack.
const WORKER_STACK_SIZE: u32 = 128 * 1024;

#[derive(Clone, Copy)]
struct Client {
    callback: u32,
    /// A word in guest memory holding the callback's argument: what the
    /// callback is passed, as Xenia passes it.
    argument: u32,
    /// Callbacks the client may still be given: frames it has room for.
    credits: u32,
    /// Frames submitted and not yet played.
    queued: u32,
}

#[derive(Default)]
struct Clients {
    slots: [Option<Client>; MAX_CLIENTS],
    /// The client whose callback the worker is running, if any.
    running: Option<usize>,
}

#[derive(Default)]
struct Driver {
    clients: Mutex<Clients>,
    /// Signalled when a client registers or a frame is submitted.
    changed: Condvar,
    /// Signalled when a callback returns.
    returned: Condvar,
}

thread_local! {
    /// Whether this is the worker thread, which runs the callbacks.
    static IS_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static DRIVER: OnceLock<Driver> = OnceLock::new();

fn driver() -> &'static Driver {
    DRIVER.get_or_init(Driver::default)
}

/// The client index of a driver handle, if it is one.
fn client_index(handle: u32) -> Option<usize> {
    let index = (handle & 0xFFFF) as usize;
    (handle & 0xFFFF_0000 == HANDLE_BASE && index < MAX_CLIENTS).then_some(index)
}

/// Starts the worker thread, once.
fn start_worker(kernel: &'static Kernel) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if let Err(err) =
            thread::spawn_host(kernel, WORKER_STACK_SIZE, move |ctx| worker(kernel, ctx))
        {
            eprintln!("error: starting the audio worker thread: {err}");
            std::process::abort();
        }
    });
}

/// Calls clients' callbacks while they have room for frames, and plays (and
/// drops) one queued frame per client every `FRAME_PERIOD`, which gives the
/// client room for another.
fn worker(kernel: &'static Kernel, ctx: &mut crate::context::PPCContext) {
    IS_WORKER.set(true);
    let driver = driver();
    let mut next_frame = Instant::now() + FRAME_PERIOD;
    let mut clients = driver.clients.lock().unwrap();
    loop {
        let now = Instant::now();
        if now >= next_frame {
            if now - next_frame > MAX_LAG {
                next_frame = now;
            }
            for client in clients.slots.iter_mut().flatten() {
                if client.queued > 0 {
                    client.queued -= 1;
                    client.credits += 1;
                }
            }
            next_frame += FRAME_PERIOD;
            continue;
        }

        let due = clients
            .slots
            .iter_mut()
            .enumerate()
            .find_map(|(index, slot)| slot.as_mut().filter(|c| c.credits > 0).map(|c| (index, c)));
        if let Some((index, client)) = due {
            client.credits -= 1;
            let (callback, argument) = (client.callback, client.argument);
            clients.running = Some(index);
            // Unlocked: the callback submits frames.
            drop(clients);
            thread::call(kernel, ctx, callback, &[argument as u64]);
            clients = driver.clients.lock().unwrap();
            clients.running = None;
            driver.returned.notify_all();
            continue;
        }

        clients = driver
            .changed
            .wait_timeout(clients, next_frame - now)
            .unwrap()
            .0;
    }
}

imports! {
    /// Registers a client: `callback_ptr` points at its callback and the
    /// callback's argument (two words). Stores its driver handle at
    /// `driver_ptr`.
    fn XAudioRegisterRenderDriverClient(cx, callback_ptr: u32, driver_ptr: u32) -> u32 {
        let kernel = super::get();
        let callback = cx.mem.load_u32(callback_ptr);
        let callback_argument = cx.mem.load_u32(callback_ptr + 4);
        let mut clients = driver().clients.lock().unwrap();
        let Some(index) = clients.slots.iter().position(Option::is_none) else {
            return status::NO_MEMORY;
        };
        let Ok(argument) = kernel.system.alloc(cx.mem, 4, 0) else {
            return status::NO_MEMORY;
        };
        cx.mem.store_u32(argument, callback_argument);
        clients.slots[index] = Some(Client {
            callback,
            argument,
            credits: MAX_QUEUED_FRAMES,
            queued: 0,
        });
        drop(clients);
        cx.mem.store_u32(driver_ptr, HANDLE_BASE | index as u32);
        start_worker(kernel);
        driver().changed.notify_all();
        status::SUCCESS
    }

    /// Unregisters a client; frames it has queued are dropped. If its
    /// callback is running, this waits for it to return (unless called from
    /// the callback): the game's shutdown wakes its mixer thread right after,
    /// and the mixer exits only if no frame is being mixed.
    fn XAudioUnregisterRenderDriverClient(cx, driver_handle: u32) -> u32 {
        let Some(index) = client_index(driver_handle) else {
            return status::INVALID_HANDLE;
        };
        let driver = driver();
        let mut clients = driver.clients.lock().unwrap();
        let Some(client) = clients.slots[index].take() else {
            return status::SUCCESS;
        };
        if !IS_WORKER.get() {
            while clients.running == Some(index) {
                clients = driver.returned.wait(clients).unwrap();
            }
        }
        drop(clients);
        let _ = super::get().system.release(cx.mem, client.argument);
        status::SUCCESS
    }

    /// Stores at `mask_ptr` which voice categories' volumes have changed
    /// since the last call (a bit each): none, as they never change. The
    /// mixer polls this; like Xenia, it yields the host thread so the
    /// polling does not starve the others.
    fn XAudioGetVoiceCategoryVolumeChangeMask(cx, driver_handle: u32, mask_ptr: u32) -> u32 {
        if client_index(driver_handle).is_none() {
            return status::INVALID_HANDLE;
        }
        std::thread::yield_now();
        cx.mem.store_u32(mask_ptr, 0);
        status::SUCCESS
    }

    /// Stores at `volume_ptr` the system's volume for a voice category, as
    /// a float: always full, 1.0, as Xenia gives it.
    fn XAudioGetVoiceCategoryVolume(cx, category: u32, volume_ptr: u32) -> u32 {
        cx.mem.store_u32(volume_ptr, 1.0f32.to_bits());
        status::SUCCESS
    }

    /// Queues the frame at `samples` to be played. It is not read: there is
    /// no sound output.
    fn XAudioSubmitRenderDriverFrame(cx, driver_handle: u32, samples: u32) -> u32 {
        let Some(index) = client_index(driver_handle) else {
            return status::INVALID_HANDLE;
        };
        if let Some(client) = &mut driver().clients.lock().unwrap().slots[index] {
            client.queued = (client.queued + 1).min(MAX_QUEUED_FRAMES);
        }
        status::SUCCESS
    }
}
