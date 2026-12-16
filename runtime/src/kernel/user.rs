//! XAM's players: who is signed in on each controller, from the user's
//! config. Only the first controller ever has a profile signed in.

use super::abi::imports;
use crate::config;

/// `XUSER_INDEX_ANY`: any controller.
const USER_INDEX_ANY: u32 = 0xFF;

/// The sign-in state of the player on controller `user_index`.
fn sign_in_state(user_index: u32) -> config::SignInState {
    match user_index {
        0 | USER_INDEX_ANY => config::get().sign_in,
        _ => config::SignInState::NotSignedIn,
    }
}

imports! {
    /// Whether a profile is signed in on controller `user_index` (0-3, or
    /// any): `XUSER_SIGNIN_STATE`.
    fn XamUserGetSigninState(cx, user_index: u32) -> u32 {
        sign_in_state(user_index) as u32
    }
}
