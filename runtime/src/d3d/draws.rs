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
//!   the vertices follow in the command buffer, written by the caller.
//! - 0x825D1B78 `BeginIndexedVertices`, likewise; r7 is the index count, and
//!   its draw is always a triangle list with 32-bit indices.
//! - 0x825D1B30 `DrawPrimitiveUP(device, primitive, vertex count, vertices,
//!   stride)`, which is `BeginVertices` and a copy of the caller's vertices:
//!   hooked as well, for those vertices.
//! - 0x825D7620 `ClearF(device, flags, rect, colour, depth, stencil)`, which
//!   D3D draws as a rectangle.
//!
//! Each is recorded before the original runs, with the device's state as
//! the game set it for the call.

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
        capture::record_draw(device, kind, primitive, count);
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_draw_indexed_vertices(ctx, base) };
    }
}

guest_hook! {
    "825D2070" => fn draw_vertices(ctx, base) calls original_draw_vertices {
        let (device, primitive, count) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r6.u32());
        census::record(device, Kind::Vertices, primitive, count);
        let kind = DrawKind::Vertices { start: ctx.r5.u32() };
        capture::record_draw(device, kind, primitive, count);
        // SAFETY: as above.
        unsafe { original_draw_vertices(ctx, base) };
    }
}

guest_hook! {
    "825D1680" => fn begin_vertices(ctx, base) calls original_begin_vertices {
        let (device, primitive, count) = (ctx.r3.u32(), ctx.r4.u32(), ctx.r5.u32());
        census::record(device, Kind::BeginVertices, primitive, count);
        capture::record_draw(device, DrawKind::Immediate, primitive, count);
        // SAFETY: as above.
        unsafe { original_begin_vertices(ctx, base) };
    }
}

guest_hook! {
    "825D1B78" => fn begin_indexed_vertices(ctx, base) calls original_begin_indexed_vertices {
        let (device, count) = (ctx.r3.u32(), ctx.r7.u32());
        census::record(device, Kind::BeginIndexedVertices, TRIANGLE_LIST, count);
        capture::record_draw(device, DrawKind::ImmediateIndexed, TRIANGLE_LIST, count);
        // SAFETY: as above.
        unsafe { original_begin_indexed_vertices(ctx, base) };
    }
}

guest_hook! {
    "825D1B30" => fn draw_primitive_up(ctx, base) calls original_draw_primitive_up {
        // Read before the call, which is free to change them.
        let (count, vertices, stride) = (ctx.r5.u32(), ctx.r6.u32(), ctx.r7.u32());
        // SAFETY: as above. Its BeginVertices records the draw.
        unsafe { original_draw_primitive_up(ctx, base) };
        capture::attach_vertices(vertices, count, stride);
    }
}

guest_hook! {
    "825D7620" => fn clear(ctx, base) calls original_clear {
        census::record_clear();
        capture::record_clear(
            ctx.r4.u32(),
            ctx.r5.u32(),
            ctx.r6.u32(),
            f64::from_bits(ctx.f[1].0) as f32,
            ctx.r7.u32(),
        );
        // SAFETY: as above.
        unsafe { original_clear(ctx, base) };
    }
}
