//! The XMA decoder, the audio hardware that decodes XMA (compressed audio)
//! into PCM, as the audio driver sets it up: its registers, at
//! [`REGISTERS_BASE`], and the array of decoder contexts in physical memory
//! whose address they hold. Layout and initial values are Xenia's.
//!
//! The registers are plain memory: the game's audio library reads them
//! directly, as on the console. Nothing decodes yet, so the kick, lock and
//! clear registers it writes to start and stop contexts are only stored.
//!
//! The game takes contexts with `XMACreateContext`, and is given their
//! addresses in the 0xE0000000 view, where Xenia's system heap gives out
//! physical memory.

use std::io;
use std::sync::{Mutex, OnceLock};

use super::Kernel;
use super::abi::imports;
use super::heap::PAGE_READWRITE;
use super::status;
use crate::layout::{PHYSICAL_VIEW_4K, PHYSICAL_VIEW_4K_OFFSET, physical_address, view_address};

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

/// The context array, once allocated.
struct Contexts {
    /// The first context's guest address, in the 0xE0000000 view, and its
    /// physical address.
    first: u32,
    first_physical: u32,
    /// Which contexts the game holds.
    in_use: Mutex<[bool; CONTEXT_COUNT as usize]>,
}

static CONTEXTS: OnceLock<Contexts> = OnceLock::new();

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
            // The 0xE0000000 view, which the game is given contexts in,
            // does not show physical page 0.
            PHYSICAL_VIEW_4K_OFFSET,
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
    let first = view_address(PHYSICAL_VIEW_4K, contexts)
        .ok_or_else(|| io::Error::other("the XMA contexts are outside the 0xE0000000 view"))?;
    let _ = CONTEXTS.set(Contexts {
        first,
        first_physical: contexts,
        in_use: Mutex::new([false; CONTEXT_COUNT as usize]),
    });
    Ok(())
}

imports! {
    /// Takes a free decoder context, zeroed, and stores its guest address at
    /// `context_ptr`. Returns `STATUS_NO_MEMORY` if all are taken.
    fn XMACreateContext(cx, context_ptr: u32) -> u32 {
        let contexts = CONTEXTS.get().expect("XMA contexts allocated at start");
        let mut in_use = contexts.in_use.lock().unwrap();
        let Some(index) = in_use.iter().position(|&used| !used) else {
            return status::NO_MEMORY;
        };
        in_use[index] = true;
        let context = contexts.first + index as u32 * CONTEXT_SIZE;
        cx.mem.fill(context, CONTEXT_SIZE, 0);
        cx.mem.store_u32(context_ptr, context);
        status::SUCCESS
    }

    /// Gives back the context at `context` (its address in any physical
    /// view), zeroed. An address that is not a context taken with
    /// `XMACreateContext` is reported and ignored. Returns success, which the
    /// game does not read.
    fn XMAReleaseContext(cx, context: u32) -> u32 {
        let contexts = CONTEXTS.get().expect("XMA contexts allocated at start");
        let index = physical_address(context)
            .and_then(|physical| physical.checked_sub(contexts.first_physical))
            .filter(|offset| offset % CONTEXT_SIZE == 0 && offset / CONTEXT_SIZE < CONTEXT_COUNT)
            .map(|offset| (offset / CONTEXT_SIZE) as usize);
        let mut in_use = contexts.in_use.lock().unwrap();
        match index {
            Some(index) if in_use[index] => {
                in_use[index] = false;
                let address = contexts.first + index as u32 * CONTEXT_SIZE;
                cx.mem.fill(address, CONTEXT_SIZE, 0);
            }
            _ => eprintln!(
                "warning: XMAReleaseContext of {context:#010X}, which is not a context in use, \
                 called from {:#010X}",
                cx.ctx.lr as u32
            ),
        }
        status::SUCCESS
    }
}
