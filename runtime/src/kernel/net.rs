//! Networking: XAM's Winsock (`NetDll_*`), which takes the caller type
//! (`XNCALLER_*`) as an extra first argument.
//!
//! There is no network: starting XNet or Winsock fails as it does when the
//! console's network stack is not ready, so the game runs offline. Winsock
//! calls made anyway fail as they do before a successful `WSAStartup`.

use super::abi::imports;
use super::dispatcher::{header, init_header, kind};
use super::handles::Object;
use super::thread::set_last_error;

/// Winsock's "network subsystem is unavailable".
const WSASYSNOTREADY: u32 = 10091;
/// Winsock's "`WSAStartup` has not succeeded".
const WSANOTINITIALISED: u32 = 10093;
/// What `socket` returns on failure.
const INVALID_SOCKET: u32 = 0xFFFF_FFFF;
/// What `WSACreateEvent` returns on failure.
const WSA_INVALID_EVENT: u32 = 0;
/// Winsock's "not enough memory".
const WSA_NOT_ENOUGH_MEMORY: u32 = 8;

/// `XNADDR`: the console's addresses, as other consoles reach it (LAN and
/// online IPv4 addresses, online port, Ethernet address, online key).
const XNADDR_SIZE: u32 = 36;
/// `XNET_GET_XNADDR_NONE`: the console has no address: no network.
const XNET_GET_XNADDR_NONE: u32 = 0x0000_0001;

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

    /// Opens a socket of address family `af`, `kind` (`SOCK_*`) and
    /// `protocol`: the game asks for UDP, or VDP (0xFE, the console's game
    /// data and voice protocol). It always fails, since Winsock never
    /// started: returns `INVALID_SOCKET`, with the error for
    /// `WSAGetLastError`.
    fn NetDll_socket(cx, caller: u32, af: u32, kind: u32, protocol: u32) -> u32 {
        set_last_error(cx.mem, cx.ctx, WSANOTINITIALISED);
        INVALID_SOCKET
    }

    /// Fills the `XNADDR` at `address` with the console's own addresses, and
    /// returns `XNET_GET_XNADDR_*` flags for how it got them. There is no
    /// network, so there are none: the block is zeroed and the flags say
    /// `NONE`.
    fn NetDll_XNetGetTitleXnAddr(cx, caller: u32, address: u32) -> u32 {
        if address != 0 {
            cx.mem.fill(address, XNADDR_SIZE, 0);
        }
        XNET_GET_XNADDR_NONE
    }

    /// Makes a Winsock event: a manual-reset event, not set, with a handle
    /// like `NtCreateEvent`'s, which the game may wait on and close. It is
    /// made even though Winsock never started, as Xenia makes it: the game
    /// stores it without checking. Nothing sets it, with no network.
    fn NetDll_WSACreateEvent(cx) -> u32 {
        let kernel = super::get();
        let Ok(event) = kernel.system.alloc(cx.mem, header::SIZE, 0) else {
            set_last_error(cx.mem, cx.ctx, WSA_NOT_ENOUGH_MEMORY);
            return WSA_INVALID_EVENT;
        };
        init_header(cx.mem, event, kind::NOTIFICATION_EVENT, header::SIZE, 0);
        kernel.handles.insert(Object::Dispatcher(event))
    }
    /// Asks Xbox Live's QoS service to measure the connection, storing an
    /// `XNQOS` pointer at `qos_ptr` and setting `event` when it is done. It
    /// always fails, as Winsock never started: `qos_ptr` and `event` are left
    /// alone (the game zeroes the pointer before asking, and reads it only
    /// once a measurement is ready).
    fn NetDll_XNetQosServiceLookup(cx, caller: u32, flags: u32, event: u32, qos_ptr: u32) -> u32 {
        set_last_error(cx.mem, cx.ctx, WSANOTINITIALISED);
        WSANOTINITIALISED
    }
}
