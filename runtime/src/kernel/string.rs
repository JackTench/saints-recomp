//! Counted strings, as the kernel passes them: `ANSI_STRING`, and the
//! NUL-terminated strings they are made from.

use super::abi::{CStrPtr, imports};
use crate::memory::GuestMemory;

/// `ANSI_STRING`.
mod ansi {
    /// u16: the length in bytes, without a terminator.
    pub const LENGTH: u32 = 0x00;
    /// u16: the buffer's size in bytes.
    pub const MAXIMUM_LENGTH: u32 = 0x02;
    /// u32: the buffer's address.
    pub const BUFFER: u32 = 0x04;
}

/// The longest string read from guest memory: a guard against a missing
/// terminator, far above any path the game builds.
const MAX_C_STRING: u32 = 0x1_0000;

/// The bytes of the NUL-terminated string at `address`, without the NUL.
pub fn read_c_string(mem: &GuestMemory, address: u32) -> Vec<u8> {
    let mut text = Vec::new();
    for offset in 0..MAX_C_STRING {
        match mem.load_u8(address.wrapping_add(offset)) {
            0 => break,
            byte => text.push(byte),
        }
    }
    text
}

/// The bytes of the `ANSI_STRING` at `address`.
pub fn read_ansi_string(mem: &GuestMemory, address: u32) -> Vec<u8> {
    let length = mem.load_u16(address + ansi::LENGTH);
    let buffer = mem.load_u32(address + ansi::BUFFER);
    let mut text = vec![0; length as usize];
    if buffer != 0 {
        mem.read_bytes(buffer, &mut text);
    }
    text
}

imports! {
    /// Makes the `ANSI_STRING` at `destination` describe the string at
    /// `source`, in place: no copy. A null source makes an empty string.
    fn RtlInitAnsiString(cx, destination: u32, source: CStrPtr) {
        let length = if source.0 == 0 {
            0
        } else {
            read_c_string(cx.mem, source.0).len() as u32
        };
        // The console's kernel caps the length to fit the u16 fields.
        let length = length.min(u16::MAX as u32 - 1) as u16;
        let maximum = if source.0 == 0 { 0 } else { length + 1 };
        cx.mem.store_u16(destination + ansi::LENGTH, length);
        cx.mem.store_u16(destination + ansi::MAXIMUM_LENGTH, maximum);
        cx.mem.store_u32(destination + ansi::BUFFER, source.0);
    }
}

