//! XAM's notifications: the pop-ups the system shows over the game (sign-in,
//! achievements, controller connected), and the queue that tells the game
//! about the same events.
//!
//! There is no system UI, so nothing is shown.

use super::abi::imports;

imports! {
    /// Sets the corner and edges the pop-ups appear at (`XNOTIFYUI_POS_*`
    /// bits). Nothing is shown, so the position is ignored.
    fn XNotifyPositionUI(cx, position: u32) {}
}
