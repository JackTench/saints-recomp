//! XAM's in-process messages: calls into XAM's built-in "apps", each a
//! numbered service that takes a message number and an argument block. The
//! game reaches the music player (XMP) this way; its XMP wrappers pass
//! client 2 in each block.
//!
//! The only app here is the music player, which never plays: the player has
//! no music of their own to play over the game's, so the game's soundtrack
//! is heard. Other apps and messages stop the program, so they show up once
//! the game needs them.

use super::abi::{Cx, imports};

/// The music player's app number.
const APP_XMP: u32 = 0xFA;

/// `XMPGetStatus`: `{u32 client, u32 state_ptr}`; stores the player's state
/// at `state_ptr`.
const XMP_GET_STATUS: u32 = 0x0007_0009;

/// `XMP_STATE_IDLE`: not playing or paused.
const XMP_STATE_IDLE: u32 = 0;

/// The message's result: an HRESULT, as the game's wrappers read it.
const S_OK: u32 = 0;

/// Stops on a message nothing here handles yet.
fn refuse(cx: &Cx, app: u32, message: u32, buffer: u32, buffer_length: u32) -> ! {
    eprintln!(
        "error: XMsgInProcessCall to app {app:#X} with message {message:#010X} (buffer \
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
        match (app, message) {
            (APP_XMP, XMP_GET_STATUS) => {
                let state_ptr = cx.mem.load_u32(buffer + 4);
                cx.mem.store_u32(state_ptr, XMP_STATE_IDLE);
                S_OK
            }
            _ => refuse(cx, app, message, buffer, buffer_length),
        }
    }
}
