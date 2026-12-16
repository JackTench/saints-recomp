//! The title's lifecycle, as the kernel tracks it.

use std::sync::Mutex;

use super::abi::imports;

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
}
