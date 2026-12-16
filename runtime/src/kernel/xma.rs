//! The XMA decoder, the audio hardware that decodes XMA (compressed audio)
//! into PCM, as the audio driver sets it up: its registers, at
//! [`REGISTERS_BASE`], and the array of decoder contexts in physical memory
//! whose address they hold. Layout and initial values are Xenia's.
//!
//! The registers are plain memory: the game's audio library reads them
//! directly, as on the console. Nothing decodes yet, so the kick, lock and
//! clear registers it writes to start and stop contexts are only stored.

use std::io;

use super::Kernel;
use super::heap::PAGE_READWRITE;

/// The registers, register `n` at `REGISTERS_BASE + n * 4`. Each holds its
/// value little-endian (byte-reversed from guest data), as the game reads
/// and writes them with `lwbrx` / `stwbrx`.
pub const REGISTERS_BASE: u32 = 0x7FEA_0000;
pub const REGISTERS_SIZE: u32 = 0x1_0000;

/// Register indices.
mod register {
    /// The context array's physical address.
    pub const CONTEXT_ARRAY_ADDRESS: u32 = 0x600;
    /// The context the hardware takes up next.
    pub const NEXT_CONTEXT_INDEX: u32 = 0x607;
}

/// Contexts in the array: one bit each in the 10 kick, lock and clear
/// registers.
const CONTEXT_COUNT: u32 = 320;
/// `XMA_CONTEXT_DATA`.
const CONTEXT_SIZE: u32 = 64;
/// The array's alignment, as Xenia allocates it.
const CONTEXT_ARRAY_ALIGNMENT: u32 = 256;

/// Maps the registers and allocates the context array, zeroed, in physical
/// memory, as the console's kernel does at boot.
pub fn start(kernel: &Kernel) -> io::Result<()> {
    let mem = &kernel.memory;
    mem.commit(REGISTERS_BASE, REGISTERS_SIZE)
        .map_err(|err| io::Error::new(err.kind(), format!("mapping the XMA registers: {err}")))?;
    let (contexts, _) = kernel
        .physical
        .allocate_in(
            mem,
            CONTEXT_COUNT * CONTEXT_SIZE,
            CONTEXT_ARRAY_ALIGNMENT,
            0,
            u32::MAX,
            true,
            true,
            PAGE_READWRITE,
        )
        .map_err(|err| io::Error::other(format!("allocating the XMA contexts: {err:?}")))?;
    let write =
        |index: u32, value: u32| mem.write_bytes(REGISTERS_BASE + index * 4, &value.to_le_bytes());
    write(register::CONTEXT_ARRAY_ADDRESS, contexts);
    write(register::NEXT_CONTEXT_INDEX, 1);
    Ok(())
}
