//! XAM's messages: calls into XAM's built-in "apps", each a numbered
//! service that takes a message number and an argument block, made either
//! at once (`XMsgInProcessCall`) or as an overlapped request
//! (`XMsgStartIORequest`). The game reaches the music player (XMP), whose
//! wrappers pass client 2 in each block, and XGI (the game's link to Live:
//! presence, achievements, stats) this way.
//!
//! The music player never plays: the player has no music of their own to
//! play over the game's, so the game's soundtrack is heard. XGI's requests
//! are for Live, which is never reached, so they succeed and are dropped.
//! Other apps and messages stop the program, so they show up once the game
//! needs them.

use super::abi::{Cx, imports};
use super::overlapped;
use super::status::hresult::S_OK;

/// The music player's app number.
const APP_XMP: u32 = 0xFA;
/// XGI's app number.
const APP_XGI: u32 = 0xFB;

/// `XMPGetStatus`: `{u32 client, u32 state_ptr}`; stores the player's state
/// at `state_ptr`.
const XMP_GET_STATUS: u32 = 0x0007_0009;
/// `XUserSetContext`: `{u32 user index, u32, u64, u32 context ID, u32
/// value}` (24 bytes), the game's state (mode, map) for Live presence and
/// matchmaking.
const XGI_USER_SET_CONTEXT: u32 = 0x000B_0006;

/// `XMP_STATE_IDLE`: not playing or paused.
const XMP_STATE_IDLE: u32 = 0;

/// Runs `message` for `app` with the argument block at `buffer`, for
/// `function`, and returns the app's result (an HRESULT, as the game's
/// wrappers read it).
fn dispatch(
    cx: &Cx,
    function: &str,
    app: u32,
    message: u32,
    buffer: u32,
    buffer_length: u32,
) -> u32 {
    match (app, message) {
        (APP_XMP, XMP_GET_STATUS) => {
            let state_ptr = cx.mem.load_u32(buffer + 4);
            cx.mem.store_u32(state_ptr, XMP_STATE_IDLE);
            S_OK
        }
        // There is no presence to show it in, offline.
        (APP_XGI, XGI_USER_SET_CONTEXT) => S_OK,
        _ => refuse(cx, function, app, message, buffer, buffer_length),
    }
}

/// Stops on a message nothing here handles yet.
fn refuse(cx: &Cx, function: &str, app: u32, message: u32, buffer: u32, buffer_length: u32) -> ! {
    eprintln!(
        "error: {function} to app {app:#X} with message {message:#010X} (buffer \
         {buffer:#010X}, length {buffer_length:#X}), which is not supported yet, called from \
         {:#010X}",
        cx.ctx.lr as u32
    );
    std::process::abort();
}

imports! {
    /// Sends `message` to XAM app `app` with the argument block at
    /// `buffer`, and returns the app's result. The game passes 0 for
    /// `buffer_length`.
    fn XMsgInProcessCall(cx, app: u32, message: u32, buffer: u32, buffer_length: u32) -> u32 {
        dispatch(cx, "XMsgInProcessCall", app, message, buffer, buffer_length)
    }

    /// Sends `message` to XAM app `app` as a request, which completes at
    /// once: with an overlapped block, the result goes there and the call
    /// returns `ERROR_IO_PENDING`; without one, the result is returned.
    fn XMsgStartIORequest(
        cx,
        app: u32,
        message: u32,
        overlapped_ptr: u32,
        buffer: u32,
        buffer_length: u32,
    ) -> u32 {
        const NAME: &str = "XMsgStartIORequest";
        let result = dispatch(cx, NAME, app, message, buffer, buffer_length);
        overlapped::finish(cx, NAME, overlapped_ptr, result)
    }
}
