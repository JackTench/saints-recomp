//! The display's vertical blank: a count of the vblanks so far, which the
//! command processor waits on to show each frame at most once a vblank.
//!
//! The count is advanced by the video driver's vblank thread
//! (`kernel::gpu`), which also raises the vblank interrupt, at the console's
//! rate, not the host display's: the game's timing stays as on the console
//! whatever the monitor runs at, and the window shows the latest frame on
//! its own schedule.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// The time between vblanks: 60 Hz.
pub const INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

struct Clock {
    /// Vblanks so far.
    count: Mutex<u64>,
    /// Notified at each.
    ticked: Condvar,
}

static CLOCK: Clock = Clock {
    count: Mutex::new(0),
    ticked: Condvar::new(),
};

/// Counts a vblank, waking whatever waits for one. Returns the new count.
pub fn tick() -> u64 {
    let mut count = CLOCK.count.lock().unwrap();
    *count += 1;
    CLOCK.ticked.notify_all();
    *count
}

/// Waits until the count is past `count`, and returns it. Returns at once if
/// it already is.
pub fn wait_past(count: u64) -> u64 {
    let guard = CLOCK.count.lock().unwrap();
    *CLOCK.ticked.wait_while(guard, |now| *now <= count).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_the_next_vblank() {
        let before = *CLOCK.count.lock().unwrap();
        let waiter = std::thread::spawn(move || wait_past(before));
        std::thread::sleep(Duration::from_millis(20));
        assert!(!waiter.is_finished());
        let after = tick();
        assert_eq!(waiter.join().unwrap(), after);
        // Already past: no wait.
        assert_eq!(wait_past(before), after);
    }
}
