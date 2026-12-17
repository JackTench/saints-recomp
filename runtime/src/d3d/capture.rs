//! The per-frame draw capture: each clear and draw the game issues, with
//! everything the renderer needs to make it, copied out of the Direct3D
//! device as it is issued (see [`super::device`]), in order. `VdSwap` ends
//! the frame and hands it to the window (see [`crate::render::frames`]),
//! which draws the latest one; frames it does not get to are dropped.
//!
//! The copy is taken on the game's thread, when the draw is made: the
//! device's state, and memory the draw points to, may change as soon as the
//! call returns. It is on only while there is a renderer to take the frames
//! (never headless).
//!
//! `BeginVertices` hands the caller room in the command buffer, which it
//! writes the draw's vertices to after the call returns (`DrawPrimitiveUP`
//! copies its own there). So the room is noted with the draw, and copied at
//! the capture's next event (draw, clear or end of frame): by then the
//! game has written it, and nothing has written over it, since D3D's next
//! commands go after it.
//!
//! What a draw does not carry yet: `BeginIndexedVertices`' indices and
//! vertices, the contents of vertex and index buffers (their fetch
//! constants and the index buffer object are), and textures (their fetch
//! constants are).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::device::{self, Registers, VertexElement};
use super::shaders::{ShaderSet, Stage};
use crate::kernel;

/// One frame's commands, in the order the game issued them.
#[derive(Debug, Default)]
pub struct Capture {
    pub commands: Vec<Command>,
}

#[derive(Debug)]
pub enum Command {
    Clear(Clear),
    Draw(Box<Draw>),
}

/// `ClearF(flags, rect, colour, depth, stencil)`.
#[derive(Debug)]
pub struct Clear {
    /// Bits 0-3 the four colour targets, 0x10 depth, 0x20 stencil.
    pub flags: u32,
    /// Left, top, right, bottom; None for the whole target.
    pub rect: Option<[i32; 4]>,
    pub colour: [f32; 4],
    #[allow(
        dead_code,
        reason = "for depth targets, which the renderer has none of yet"
    )]
    pub depth: f32,
    #[allow(
        dead_code,
        reason = "for depth targets, which the renderer has none of yet"
    )]
    pub stencil: u32,
}

/// A draw, and the device's state at it.
#[derive(Debug)]
pub struct Draw {
    pub kind: DrawKind,
    /// The GPU's primitive type (`VGT_DRAW_INITIATOR.PRIM_TYPE`).
    pub primitive: u32,
    /// Vertices, or indices for indexed kinds.
    pub count: u32,
    pub vertex_shader: ShaderSet,
    pub pixel_shader: ShaderSet,
    /// Raw bits, host order: register n's x, y, z, w.
    pub vertex_constants: Box<[[u32; 4]; device::CONSTANT_REGISTERS]>,
    pub pixel_constants: Box<[[u32; 4]; device::CONSTANT_REGISTERS]>,
    pub fetch_constants: [[u32; device::FETCH_WORDS]; device::FETCH_SLOTS],
    pub registers: Registers,
    pub declaration: Vec<VertexElement>,
    /// The vertices, where the draw passed them itself.
    pub vertices: Option<Vertices>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawKind {
    /// `DrawIndexedVertices`, from the index buffer set.
    Indexed {
        base_vertex: i32,
        start_index: u32,
        /// The index buffer object.
        index_buffer: u32,
    },
    /// `DrawVertices`.
    Vertices { start: u32 },
    /// `BeginVertices`: the vertices follow in the command buffer.
    Immediate,
    /// `BeginIndexedVertices`: a triangle list, 32-bit indices, both in the
    /// command buffer.
    ImmediateIndexed,
}

/// Vertices a draw passed itself, as the game wrote them.
#[derive(Debug)]
pub struct Vertices {
    pub stride: u32,
    /// In the guest's byte order: each element is swapped as its format
    /// needs when it is uploaded.
    pub data: Vec<u8>,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static CURRENT: Mutex<Current> = Mutex::new(Current {
    capture: None,
    pending: None,
});

/// The frame being captured.
struct Current {
    capture: Option<Capture>,
    /// The last draw's vertices, still to be copied: written in place after
    /// `BeginVertices`.
    pending: Option<Pending>,
}

/// Where a draw's vertices are being written, at guest address `data`.
struct Pending {
    data: u32,
    count: u32,
    stride: u32,
}

impl Current {
    /// Copies the last draw's vertices, now that the game has written them.
    fn take_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let Some(Command::Draw(draw)) = self.capture.as_mut().and_then(|c| c.commands.last_mut())
        else {
            return;
        };
        let mut bytes = vec![0; (pending.count * pending.stride) as usize];
        kernel::get().memory.read_bytes(pending.data, &mut bytes);
        draw.vertices = Some(Vertices {
            stride: pending.stride,
            data: bytes,
        });
    }
}

/// Starts capturing, from the next frame: called once there is a renderer.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn push(command: Command) {
    let mut current = CURRENT.lock().unwrap();
    current.take_pending();
    current
        .capture
        .get_or_insert_with(Capture::default)
        .commands
        .push(command);
}

/// Records a draw on `device`, with the device's state as it is now.
pub fn record_draw(device: u32, kind: DrawKind, primitive: u32, count: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let draw = Draw {
        kind,
        primitive,
        count,
        vertex_shader: ShaderSet::of(
            memory.load_u32(device + device::VERTEX_SHADER),
            Stage::Vertex,
        ),
        pixel_shader: ShaderSet::of(memory.load_u32(device + device::PIXEL_SHADER), Stage::Pixel),
        vertex_constants: device::read_constants(memory, device, device::VERTEX_CONSTANTS),
        pixel_constants: device::read_constants(memory, device, device::PIXEL_CONSTANTS),
        fetch_constants: device::read_fetch_constants(memory, device),
        registers: Registers::read(memory, device),
        declaration: device::read_declaration(memory, device),
        vertices: None,
    };
    push(Command::Draw(Box::new(draw)));
}

/// Notes that the draw recorded last (by `BeginVertices`) has its
/// vertices, `count` of `stride` bytes, written at guest address `data`
/// after the call; they are copied at the next event.
pub fn defer_vertices(data: u32, count: u32, stride: u32) {
    if !enabled() || data == 0 {
        return;
    }
    CURRENT.lock().unwrap().pending = Some(Pending {
        data,
        count,
        stride,
    });
}

/// Records `ClearF(flags, rect, colour, depth, stencil)`: `rect` points to
/// four ints, `colour` to four floats; either may be null.
pub fn record_clear(flags: u32, rect: u32, colour: u32, depth: f32, stencil: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let mut words = [0; 4];
    let rect = (rect != 0).then(|| {
        device::read_words(memory, rect, &mut words);
        words.map(|word| word as i32)
    });
    let colour = if colour == 0 {
        [0.0; 4]
    } else {
        device::read_words(memory, colour, &mut words);
        words.map(f32::from_bits)
    };
    push(Command::Clear(Clear {
        flags,
        rect,
        colour,
        depth,
        stencil,
    }));
}

/// Ends the frame: the commands since the last, or None if capturing is off.
/// Called by `VdSwap`.
pub fn end_frame() -> Option<Arc<Capture>> {
    if !enabled() {
        return None;
    }
    let mut current = CURRENT.lock().unwrap();
    current.take_pending();
    Some(Arc::new(current.capture.take().unwrap_or_default()))
}
