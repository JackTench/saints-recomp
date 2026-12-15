//! Where things live in guest memory.
//!
//! The image and code addresses come from the recompiled code itself
//! (build/recomp/ppc_config.h, read by build.rs), so they always match the
//! code the runtime links.

#[allow(
    dead_code,
    reason = "generated: every constant of ppc_config.h, used or not"
)]
mod ppc_config {
    include!(concat!(env!("OUT_DIR"), "/ppc_config.rs"));
}

pub use ppc_config::{PPC_CODE_BASE, PPC_CODE_SIZE, PPC_IMAGE_BASE, PPC_IMAGE_SIZE};

/// Table of host function pointers for indirect calls, right after the image:
/// one 8-byte slot per 4-byte guest instruction in the code range. The
/// recompiled code reads it itself (XenonRecomp's `PPC_LOOKUP_FUNC`), so this
/// address is fixed by the code, and the guest must never be given it.
pub const FUNCTION_TABLE_BASE: u32 = PPC_IMAGE_BASE + PPC_IMAGE_SIZE;
pub const FUNCTION_TABLE_SIZE: u32 = PPC_CODE_SIZE * 2;

// The table must fit in the 32-bit guest space without wrapping.
const _: () = assert!(
    FUNCTION_TABLE_BASE as u64 + FUNCTION_TABLE_SIZE as u64 <= 1 << 32,
    "function table runs past the end of guest memory"
);
