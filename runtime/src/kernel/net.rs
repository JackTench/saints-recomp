//! Networking: XAM's Winsock (`NetDll_*`), which takes the caller type
//! (`XNCALLER_*`) as an extra first argument.
//!
//! There is no network: starting XNet or Winsock fails as it does when the
//! console's network stack is not ready, so the game runs offline.

use super::abi::imports;

/// Winsock's "network subsystem is unavailable".
const WSASYSNOTREADY: u32 = 10091;

imports! {
    /// Starts Winsock for the caller at `version` (major in the low byte),
    /// filling the `WSADATA` at `data` on success. It always fails: no
    /// network. Winsock returns the error itself, rather than setting the
    /// last error, and leaves `data` alone.
    fn NetDll_WSAStartup(cx, caller: u32, version: u32, data: u32) -> u32 {
        WSASYSNOTREADY
    }

    /// Starts the console's network stack (XNet), with the
    /// `XNetStartupParams` at `params` (null for the defaults). It always
    /// fails, as Winsock's startup does: no network. The game does not
    /// check the result.
    fn NetDll_XNetStartup(cx, caller: u32, params: u32) -> u32 {
        WSASYSNOTREADY
    }
}
