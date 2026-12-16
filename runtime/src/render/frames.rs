//! The frames the game presents, handed from the guest thread that calls
//! `VdSwap` to the window thread that shows them.
//!
//! `VdSwap` must not wait for the window or the GPU: the game would run at
//! whatever pace the display or the driver set, and stall if the window did.
//! So it only leaves its frame here, replacing any the window has not taken
//! yet, and wakes the window thread. The window shows the latest frame each
//! time it gets round to it; the frames in between are dropped.
//!
//! The wake is an SDL event, which the window's event loop is waiting on.
//! Only one is ever queued: a frame that comes while one is pending finds it
//! already on its way.

use std::sync::{Arc, Mutex, OnceLock};

use crate::d3d::capture::Capture;

/// A frame the game presented.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Which `VdSwap` it was, from 1.
    pub number: u64,
    /// The front buffer's size, as `VdSwap` was given it.
    #[allow(dead_code, reason = "for the renderer's drawing, the next step")]
    pub width: u32,
    #[allow(dead_code, reason = "for the renderer's drawing, the next step")]
    pub height: u32,
    /// What the game drew in it, if the capture was on.
    pub capture: Option<Arc<Capture>>,
}

struct Mailbox {
    latest: Option<Frame>,
    /// Whether a wake has been sent that the window has not acted on yet.
    wake_pending: bool,
}

static MAILBOX: Mutex<Mailbox> = Mutex::new(Mailbox {
    latest: None,
    wake_pending: false,
});

type Waker = Box<dyn Fn() + Send + Sync>;

static WAKER: OnceLock<Waker> = OnceLock::new();

/// Sets how the window thread is woken when a frame comes. Until it is set,
/// as when running headless, frames are only kept.
pub fn set_waker(waker: impl Fn() + Send + Sync + 'static) {
    if WAKER.set(Box::new(waker)).is_err() {
        eprintln!("warning: render: the frame waker was set twice; keeping the first");
    }
}

/// Leaves `frame` for the window, in place of any it has not taken, and
/// wakes it unless a wake is already on its way. Never blocks for long: the
/// lock is only held to swap the frame in.
pub fn publish(frame: Frame) {
    let wake = {
        let mut mailbox = MAILBOX.lock().unwrap();
        mailbox.latest = Some(frame);
        !std::mem::replace(&mut mailbox.wake_pending, true)
    };
    if wake && let Some(waker) = WAKER.get() {
        waker();
    }
}

/// The latest frame, if one came since the last call. Called by the window
/// on every wake, which also lets the next frame wake it again.
pub fn take() -> Option<Frame> {
    let mut mailbox = MAILBOX.lock().unwrap();
    mailbox.wake_pending = false;
    mailbox.latest.take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn frame(number: u64) -> Frame {
        Frame {
            number,
            width: 1280,
            height: 720,
            capture: None,
        }
    }

    fn taken() -> Option<u64> {
        take().map(|frame| frame.number)
    }

    #[test]
    fn latest_frame_wins_and_one_wake_is_pending_at_a_time() {
        static WAKES: AtomicU32 = AtomicU32::new(0);
        set_waker(|| {
            WAKES.fetch_add(1, Ordering::SeqCst);
        });
        let _ = take();
        let before = WAKES.load(Ordering::SeqCst);

        publish(frame(1));
        publish(frame(2));
        publish(frame(3));
        assert_eq!(WAKES.load(Ordering::SeqCst), before + 1);
        assert_eq!(taken(), Some(3));
        assert_eq!(taken(), None);

        // Taken: the next frame wakes again.
        publish(frame(4));
        assert_eq!(WAKES.load(Ordering::SeqCst), before + 2);
        assert_eq!(taken(), Some(4));
    }
}
