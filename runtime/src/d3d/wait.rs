//! Direct3D's waits for the GPU, made to sleep between checks.
//!
//! When the game gets ahead of the GPU, which it does every frame now that
//! frames are paced to the vblank (see [`crate::gpu::vblank`]), Direct3D
//! waits for the GPU's progress counter to pass a fence. It checks with
//! the helper hooked here (D3D survey: 0x825DAA80, called in a loop from the
//! command buffer reservation at 0x825D39A8) as fast as it can: on the
//! console that occupies one of six hardware threads, but here it would keep
//! a host core fully busy for most of each frame. So each check that finds
//! the GPU not there yet sleeps a little before Direct3D checks again.

use std::time::Duration;

/// How long to sleep after a check that has to keep waiting: short against
/// a 16.7 ms frame, as the command processor's own idle sleep.
const RECHECK: Duration = Duration::from_micros(100);

guest_hook! {
    /// D3D's GPU wait check, `(wait state) -> 1 to keep waiting, 0 when done
    /// (or when it has called its hang handler)`.
    "825DAA80" => fn check_gpu_wait(ctx, base) calls original_check_gpu_wait {
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_check_gpu_wait(ctx, base) };
        if ctx.r3.u32() == 1 {
            std::thread::sleep(RECHECK);
        }
    }
}
