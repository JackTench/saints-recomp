//! Direct3D's draw and clear entry points, hooked: each call is recorded for
//! the draw census ([`super::census`], with `--draw-census`) and the draw
//! capture ([`super::capture`], while there is a renderer), then passes
//! through to D3D, which still writes its commands for the command
//! processor.
//!
//! The entry points (D3D survey; every draw packet the game writes comes
//! from one of them):
//! - 0x825D2478 `DrawIndexedVertices(device, primitive, base vertex, start
//!   index, index count)`, indices from the device's index buffer.
//! - 0x825D2070 `DrawVertices(device, primitive, start vertex, vertex count)`.
//! - 0x825D1680 `BeginVertices(device, primitive, vertex count, stride)`:
//!   returns room in the command buffer, which the caller writes the
//!   vertices to; its "end" (moving the write pointer past them) is inlined
//!   in every caller.
//! - 0x825D1B78 `BeginIndexedVertices`, likewise; r7 is the index count, and
//!   its draw is always a triangle list with 32-bit indices.
//! - 0x825D1B30 `DrawPrimitiveUP(device, primitive, vertex count, vertices,
//!   stride)`, which is `BeginVertices` and a copy of the caller's vertices
//!   into the room it returns, so needs no hook of its own.
//! - 0x825D7620 `ClearF(device, flags, rect, colour, depth)`, which D3D
//!   draws as a rectangle. It clears the stencil to 0 (its stencil
//!   reference is a constant 0); it reads no stencil value.
//! - 0x825D8490 `Resolve(device, flags, rect, texture, point, ?, level,
//!   colour)`: copies a rectangle of a render target out of the EDRAM into
//!   a texture, and may clear it. It sets the copy registers, draws a
//!   rectangle with them, and zeroes them again, so the copy is recorded
//!   from its arguments.
//!
//! Each call may send the float constants Direct3D has marked dirty, which
//! the capture is told of (see [`super::constants`]).
//!
//! Draws are recorded after the original runs: D3D works some registers out
//! from the rest of its state as it writes a draw (RB_MODECONTROL, for one,
//! goes from depth only to colour and depth when a draw writes colour
//! again), so only then does the device hold the state the GPU draws with.
//! Clears and resolves are recorded before, from their arguments and the
//! render target the game set: `Resolve` zeroes its copy registers again on
//! the way out.

use super::capture::{self, DrawKind};
use super::census::{self, Kind};
use super::device;
use crate::kernel;

/// The GPU's triangle list, which `BeginIndexedVertices` always draws.
const TRIANGLE_LIST: u32 = 0x04;

guest_hook! {
    "825D2478" => fn draw_indexed_vertices(ctx, base) calls original_draw_indexed_vertices {
        let (device, primitive, count) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r7.u32());
        census::record(device, Kind::Indexed, primitive, count);
        let index_buffer = kernel::get().memory.load_u32(device + device::INDEX_BUFFER);
        let kind = DrawKind::Indexed {
            base_vertex: ctx.r5.u32() as i32,
            start_index: ctx.r6.u32(),
            index_buffer,
        };
        let dirty = capture::constants_dirty(device);
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_draw_indexed_vertices(ctx, base) };
        capture::constants_sent(device, dirty);
        capture::record_draw(device, kind, primitive, count);
    }
}

guest_hook! {
    "825D2070" => fn draw_vertices(ctx, base) calls original_draw_vertices {
        let (device, primitive, count) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r6.u32());
        census::record(device, Kind::Vertices, primitive, count);
        let kind = DrawKind::Vertices { start: ctx.r5.u32() };
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_draw_vertices(ctx, base) };
        capture::constants_sent(device, dirty);
        capture::record_draw(device, kind, primitive, count);
    }
}

guest_hook! {
    "825D1680" => fn begin_vertices(ctx, base) calls original_begin_vertices {
        let (device, primitive, count) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r5.u32());
        let stride = ctx.r6.u32();
        census::record(device, Kind::BeginVertices, primitive, count);
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_begin_vertices(ctx, base) };
        capture::constants_sent(device, dirty);
        capture::record_draw(device, DrawKind::Immediate, primitive, count);
        // Where the caller will write the vertices, or 0 if there was no room.
        capture::defer_vertices(device, ctx.r3.u32(), count, stride);
    }
}

guest_hook! {
    "825D1B78" => fn begin_indexed_vertices(ctx, base) calls original_begin_indexed_vertices {
        let (device, count) = (ctx.r3.u32(), ctx.r7.u32());
        census::record(device, Kind::BeginIndexedVertices, TRIANGLE_LIST, count);
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_begin_indexed_vertices(ctx, base) };
        capture::constants_sent(device, dirty);
        capture::record_draw(device, DrawKind::ImmediateIndexed, TRIANGLE_LIST, count);
    }
}

guest_hook! {
    "825D7620" => fn clear(ctx, base) calls original_clear {
        census::record_clear();
        capture::record_clear(
            ctx.r3.u32(),
            ctx.r4.u32(),
            ctx.r5.u32(),
            ctx.r6.u32(),
            f64::from_bits(ctx.f[1].0) as f32,
        );
        let device = ctx.r3.u32();
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_clear(ctx, base) };
        capture::constants_sent(device, dirty);
    }
}

guest_hook! {
    "825D8490" => fn resolve(ctx, base) calls original_resolve {
        // r8 goes unused; r9 is the level, which D3D's own copy offsets by;
        // f1 the depth to clear to.
        capture::record_resolve(
            ctx.r3.u32(),
            ctx.r4.u32(),
            ctx.r5.u32(),
            ctx.r6.u32(),
            ctx.r7.u32(),
            ctx.r9.u32(),
            ctx.r10.u32(),
            f64::from_bits(ctx.f[1].0) as f32,
        );
        let device = ctx.r3.u32();
        let dirty = capture::constants_dirty(device);
        // SAFETY: as above.
        unsafe { original_resolve(ctx, base) };
        capture::constants_sent(device, dirty);
    }
}
