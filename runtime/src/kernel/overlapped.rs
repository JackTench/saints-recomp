//! Overlapped (asynchronous) XAM requests: the game passes an
//! `XOVERLAPPED` block, XAM returns `ERROR_IO_PENDING`, and the result is
//! stored in the block when the request completes, which sets the block's
//! event. Every request here completes at once, before the call returns,
//! as Xenia's "immediate" completions do.

use super::abi::Cx;
use super::dispatcher::set_event;
use super::handles::Object;
use super::status::error;

/// `XOVERLAPPED`: 32-bit big-endian fields.
mod block {
    pub const RESULT: u32 = 0x00;
    pub const LENGTH: u32 = 0x04;
    /// The requesting thread's handle, for the completion routine.
    #[allow(dead_code, reason = "for completion routines, not supported yet")]
    pub const CONTEXT: u32 = 0x08;
    /// An event handle, or 0.
    pub const EVENT: u32 = 0x0C;
    pub const COMPLETION_ROUTINE: u32 = 0x10;
    pub const EXTENDED_ERROR: u32 = 0x18;
}

/// Completes the request whose block is at `overlapped` with `result` (a
/// Win32 error), and returns `ERROR_IO_PENDING`, what the call returns. The
/// length is 0 on success, else `0xFFFFFFFF`: Xenia found games that read
/// it as the result. A completion routine (an APC to the requesting thread)
/// is not supported yet, and stops the program.
pub fn complete(cx: &Cx, function: &str, overlapped: u32, result: u32) -> u32 {
    let length = if result == error::SUCCESS {
        0
    } else {
        u32::MAX
    };
    complete_with_length(cx, function, overlapped, result, length)
}

/// Completes the request at `overlapped` as [`complete`] does, with
/// `length` as its length: what a request that returns a count (such as
/// `XamEnumerate`'s items) puts there.
pub fn complete_with_length(
    cx: &Cx,
    function: &str,
    overlapped: u32,
    result: u32,
    length: u32,
) -> u32 {
    let mem = cx.mem;
    if mem.load_u32(overlapped + block::COMPLETION_ROUTINE) != 0 {
        eprintln!(
            "error: {function} with a completion routine, which is not supported yet, \
             called from {:#010X}",
            cx.ctx.lr as u32
        );
        std::process::abort();
    }
    mem.store_u32(overlapped + block::RESULT, result);
    mem.store_u32(overlapped + block::EXTENDED_ERROR, result);
    mem.store_u32(overlapped + block::LENGTH, length);
    let event = mem.load_u32(overlapped + block::EVENT);
    if event != 0 {
        match super::get().handles.get(event) {
            Some(Object::Dispatcher(address)) => {
                set_event(mem, address);
            }
            _ => {
                eprintln!(
                    "error: {function} with event handle {event:#010X}, which is not an event, \
                     called from {:#010X}",
                    cx.ctx.lr as u32
                );
                std::process::abort();
            }
        }
    }
    error::IO_PENDING
}

/// Returns `result` as the call's own result if there is no overlapped
/// block, else completes the request with it.
pub fn finish(cx: &Cx, function: &str, overlapped: u32, result: u32) -> u32 {
    if overlapped == 0 {
        result
    } else {
        complete(cx, function, overlapped, result)
    }
}
