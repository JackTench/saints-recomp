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

    /// Takes the next notification queued on the listener `handle` (with
    /// `match_id` not 0, only one with that ID), storing its ID at `id_ptr`
    /// and its parameter at `param_ptr`, and returns TRUE; FALSE if there is
    /// none. There never is, so it returns FALSE and stores nothing, as for
    /// a handle that is not a listener.
    fn XNotifyGetNext(cx, handle: u32, match_id: u32, id_ptr: u32, param_ptr: u32) -> u32 {
        0
    }
}
