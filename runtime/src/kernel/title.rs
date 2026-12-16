//! The title's lifecycle, as the kernel tracks it.

use std::sync::Mutex;

use super::abi::imports;
use super::status::error;

/// Registered terminate notifications: the guest addresses of their
/// registration blocks, in the order registered.
static TERMINATE_NOTIFICATIONS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

imports! {
    /// Registers (or, with `create` false, unregisters) a routine for the
    /// kernel to call when the title exits. The title never exits through the
    /// kernel here yet, so the routines are kept but not called.
    fn ExRegisterTitleTerminateNotification(cx, registration: u32, create: bool) {
        let mut registrations = TERMINATE_NOTIFICATIONS.lock().unwrap();
        registrations.retain(|&r| r != registration);
        if create {
            registrations.push(registration);
        }
    }

    /// The size of the data the title was launched with, from the title or
    /// system that launched it (a demo's return data, say). The game always
    /// starts fresh here, so there is none: stores 0 and returns
    /// `ERROR_NOT_FOUND`, as Xenia does.
    fn XamLoaderGetLaunchDataSize(cx, size_ptr: u32) -> u32 {
        if size_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        cx.mem.store_u32(size_ptr, 0);
        error::NOT_FOUND
    }
}
