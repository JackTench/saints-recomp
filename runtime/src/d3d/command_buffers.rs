//! The game's command buffers: it records most of the world on worker
//! threads, each into a Direct3D command buffer through a device of its
//! own, and runs them on its main device. See [`super::capture`] for how
//! their commands reach the frame.
//!
//! Seen at character select (2026-12-17): the main device is set up by
//! 0x82646190 itself, through the device init 0x825E25B0. Six more come
//! from 0x825DAB58, which returns each through its sixth argument; they only
//! record. `RunCommandBuffer(device, buffer)` (0x825DA380) runs a recorded
//! buffer, writing an indirect buffer packet for each run of its memory.

use super::capture;
use crate::kernel;

guest_hook! {
    "825DAB58" => fn create_device(ctx, base) calls original_create_device {
        let out = ctx.r8.u32();
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_create_device(ctx, base) };
        let device = kernel::get().memory.load_u32(out);
        if device != 0 {
            capture::add_recording_device(device);
        }
    }
}

guest_hook! {
    "825DA380" => fn run_command_buffer(ctx, base) calls original_run_command_buffer {
        capture::run_command_buffer(ctx.r4.u32());
        // It sends the device's dirty constants before the buffer runs.
        let device = ctx.r3.u32();
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_run_command_buffer(ctx, base) };
        capture::constants_sent(device, dirty);
    }
}
