//! XAM's notifications: the pop-ups the system shows over the game (sign-in,
//! achievements, controller connected), and the queue that tells the game
//! about the same events.
//!
//! There is no system UI, so nothing is shown, and no system events happen:
//! every listener's queue stays empty.

use super::abi::imports;
use super::dispatcher::{header, init_header, kind};
use super::handles::Object;

imports! {
    /// Creates a listener for the notifications in `mask` (one bit per
    /// area: system, live, friends, ...), and returns its handle, or 0 if
    /// none can be made. `max_version` caps the notification versions it
    /// takes; there are none to take. The handle can be waited on: its
    /// event, a notification event, would be set while notifications are
    /// queued, so it never is.
    fn XamNotifyCreateListener(cx, mask: u64, max_version: u32) -> u32 {
        let kernel = super::get();
        let Ok(event) = kernel.system.alloc(cx.mem, header::SIZE, 0) else {
            return 0;
        };
        init_header(cx.mem, event, kind::NOTIFICATION_EVENT, header::SIZE, 0);
        kernel.handles.insert(Object::NotifyListener(event))
    }

    /// Sets the corner and edges the pop-ups appear at (`XNOTIFYUI_POS_*`
    /// bits). Nothing is shown, so the position is ignored.
    fn XNotifyPositionUI(cx, position: u32) {}
}
