//! XAM's players: who is signed in on each controller, from the user's
//! config. Only the first controller ever has a profile signed in.

use super::abi::imports;
use super::status::{error, hresult};
use crate::config;

/// `XUSER_INDEX_ANY`: any controller.
const USER_INDEX_ANY: u32 = 0xFF;

/// Controllers there are (user indices 0-3).
const MAX_USERS: u32 = 4;
/// The most characters of a gamertag XAM gives out.
const MAX_NAME_LENGTH: usize = 15;

/// The signed-in player's XUID (their profile's ID), as Xenia's.
pub const XUID: u64 = 0xB13E_BABE_BABE_BABE;

/// The sign-in state of the player on controller `user_index`.
fn sign_in_state(user_index: u32) -> config::SignInState {
    match user_index {
        0 | USER_INDEX_ANY => config::get().sign_in,
        _ => config::SignInState::NotSignedIn,
    }
}

/// Whether a profile is signed in on controller `user_index`.
pub fn is_signed_in(user_index: u32) -> bool {
    sign_in_state(user_index) != config::SignInState::NotSignedIn
}

imports! {
    /// Whether a profile is signed in on controller `user_index` (0-3, or
    /// any): `XUSER_SIGNIN_STATE`.
    fn XamUserGetSigninState(cx, user_index: u32) -> u32 {
        sign_in_state(user_index) as u32
    }

    /// Stores the gamertag of the player on controller `user_index` at
    /// `buffer`, an ANSI string with its terminating NUL, cut to fit in
    /// `buffer_size` bytes and to 15 characters, as XAM gives it out. The
    /// name is the config's; characters outside ASCII (a host username may
    /// have them) become '?', as the game's fonts may not have them.
    fn XamUserGetName(cx, user_index: u32, buffer: u32, buffer_size: u32) -> u32 {
        if user_index >= MAX_USERS || buffer_size == 0 {
            return error::INVALID_PARAMETER;
        }
        if !is_signed_in(user_index) {
            return error::NO_SUCH_USER;
        }
        let length = MAX_NAME_LENGTH.min(buffer_size as usize - 1);
        let mut name: Vec<u8> = config::get()
            .gamertag
            .chars()
            .take(length)
            .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
            .collect();
        name.push(0);
        cx.mem.write_bytes(buffer, &name);
        error::SUCCESS
    }

    /// Stores at `xuid_ptr` the XUID of the profile on controller
    /// `user_index`, if one of the kinds in `type_mask` is signed in (the
    /// game asks for any: 7), else 0. Returns an HRESULT.
    fn XamUserGetXUID(cx, user_index: u32, type_mask: u32, xuid_ptr: u32) -> u32 {
        if xuid_ptr == 0 {
            return hresult::E_INVALIDARG;
        }
        let signed_in = user_index < MAX_USERS && is_signed_in(user_index);
        cx.mem.store_u64(xuid_ptr, if signed_in { XUID } else { 0 });
        if signed_in {
            hresult::S_OK
        } else {
            hresult::from_win32(error::NO_SUCH_USER)
        }
    }
}
