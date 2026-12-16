//! The CPU's caches, as the game asks for them: locking part of the L2
//! cache, which the GPU can read from directly. There is no cache to lock
//! here; locked memory is plain memory, committed when locked.

use super::abi::imports;
use crate::layout::{L2_LOCK_REGION_BASE, L2_LOCK_REGION_END};

imports! {
    /// Locks `size` bytes at `address` into the L2 cache, making them usable
    /// memory: Direct3D does this for buffers its worker threads share with
    /// the GPU, then zeroes them. The other arguments' meaning is not known
    /// (Direct3D passes 0, 1, 1). Returns 0, which Direct3D does not check.
    fn KeLockL2(cx, unknown0: u32, address: u32, size: u32, unknown3: u32, unknown4: u32) -> u32 {
        let in_region = address >= L2_LOCK_REGION_BASE
            && address.checked_add(size).is_some_and(|end| end <= L2_LOCK_REGION_END);
        if !in_region {
            eprintln!(
                "error: KeLockL2 of {size:#X} bytes at {address:#010X}, outside the L2 lock \
                 region {L2_LOCK_REGION_BASE:#010X}-{L2_LOCK_REGION_END:#010X}"
            );
            std::process::abort();
        }
        if let Err(err) = cx.mem.commit(address, size) {
            eprintln!("error: KeLockL2 of {size:#X} bytes at {address:#010X}: {err}");
            std::process::abort();
        }
        0
    }
}
