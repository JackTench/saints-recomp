//! Shader constants the game loads straight into the GPU, hooked so the
//! capture sees them.
//!
//! 0x825DAE10 `LoadAluConstants(device, stage, start, data, count)` writes
//! a `LOAD_ALU_CONSTANT` packet: the GPU copies `count` float4 registers
//! from `data` (a virtual address) into stage `stage`'s (0 vertex, 1 pixel)
//! float constants from `start` on. Direct3D's copy of the constants is
//! left as it was, and the game keeps those registers out of the groups
//! Direct3D sends from it (0x825D9C40, see
//! [`super::device::PIXEL_CONSTANTS_DIRTY`]), so on the GPU the loaded
//! values last until something sends that group again.
//!
//! The game loads its materials' constants this way (in the world, pixel
//! constants from 24 and from 32, such as `Diffuse_Color`), and vertex
//! constants from 24 and 192 registers from 52. Callers: 0x82233780,
//! 0x82233A00, 0x8223DA00, 0x8223E8D8.
//!
//! The data is copied when the call is made. The GPU reads it later, when
//! it gets to the packet, so this assumes the game leaves it alone until
//! the frame is drawn, as it must for the console.

use super::capture;

guest_hook! {
    "825DAE10" => fn load_alu_constants(ctx, base) calls original_load_alu_constants {
        let (device, stage, start) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r5.u32());
        let (data, count) = (ctx.r6.u32(), ctx.r7.u32());
        // The packet's register: `stage * 256 + start`, as D3D works it out.
        capture::load_constants(device, (stage << 8) + start, data, count);
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_load_alu_constants(ctx, base) };
    }
}
