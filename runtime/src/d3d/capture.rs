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
//! Indexed draws and `DrawVertices` read vertex buffers: the vertices the
//! draw uses (from its lowest index to its highest) are copied out of each
//! stream its declaration uses, and its indices out of the index buffer,
//! rebased to the first vertex copied.
//!
//! What a draw does not carry yet: `BeginIndexedVertices`' indices and
//! vertices, and textures (their fetch constants are).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::device::{self, Registers, VertexElement};
use super::shaders::{ShaderSet, Stage};
use crate::gpu::registers;
use crate::kernel;
use crate::layout::{PHYSICAL_VIEW_64K, view_address};
use crate::memory::GuestMemory;

/// Bytes a draw may copy from one stream: far more than any draw uses, so
/// only a bad index or fetch constant reaches it.
const MAX_STREAM_BYTES: u64 = 64 << 20;

/// PA_SU_SC_MODE_CNTL's MULTI_PRIM_IB_ENA: primitive restart at the reset
/// index.
const MULTI_PRIM_IB_ENA: u32 = 1 << 21;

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
    /// The vertices (and indices) the draw reads, or why they could not be
    /// copied.
    pub input: Result<Input, String>,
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

/// What a draw reads its vertices from.
#[derive(Debug)]
pub struct Input {
    /// The streams its declaration uses, by number.
    pub streams: Vec<Stream>,
    /// For indexed draws.
    pub indices: Option<Indices>,
}

/// One stream's vertices: the ones the draw reads, from the first.
#[derive(Debug)]
pub struct Stream {
    pub number: u16,
    /// Bytes from one vertex to the next.
    pub stride: u32,
    /// In the guest's byte order: each element is swapped as its format
    /// needs when it is uploaded.
    pub data: Vec<u8>,
}

/// A draw's indices, counted from the first vertex its streams hold.
#[derive(Debug)]
pub struct Indices {
    /// 32-bit indices, else 16-bit.
    pub wide: bool,
    /// In host byte order.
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
        draw.input = Ok(Input {
            streams: vec![Stream {
                number: 0,
                stride: pending.stride,
                data: bytes,
            }],
            indices: None,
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
    let fetch_constants = device::read_fetch_constants(memory, device);
    let registers = Registers::read(memory, device);
    let declaration = device::read_declaration(memory, device);
    let input = match kind {
        DrawKind::Indexed { .. } | DrawKind::Vertices { .. } => read_input(
            memory,
            device,
            kind,
            count,
            &declaration,
            &fetch_constants,
            &registers,
        ),
        // Filled in by `take_pending` once the game has written them.
        DrawKind::Immediate => Err("immediate vertices that were never written".to_owned()),
        DrawKind::ImmediateIndexed => {
            Err("indices and vertices in the command buffer (BeginIndexedVertices)".to_owned())
        }
    };
    let draw = Draw {
        primitive,
        count,
        vertex_shader: ShaderSet::of(
            memory.load_u32(device + device::VERTEX_SHADER),
            Stage::Vertex,
        ),
        pixel_shader: ShaderSet::of(memory.load_u32(device + device::PIXEL_SHADER), Stage::Pixel),
        vertex_constants: device::read_constants(memory, device, device::VERTEX_CONSTANTS),
        pixel_constants: device::read_constants(memory, device, device::PIXEL_CONSTANTS),
        fetch_constants,
        registers,
        declaration,
        input,
    };
    push(Command::Draw(Box::new(draw)));
}

/// Copies what an indexed draw or `DrawVertices` reads: the vertices from
/// the lowest it uses to the highest, out of each stream the declaration
/// names, and the indices, rebased to the first of those.
fn read_input(
    memory: &GuestMemory,
    device: u32,
    kind: DrawKind,
    count: u32,
    declaration: &[VertexElement],
    fetch_constants: &[[u32; device::FETCH_WORDS]; device::FETCH_SLOTS],
    registers: &Registers,
) -> Result<Input, String> {
    if count == 0 {
        return Err("no vertices".to_owned());
    }
    let (first, last, indices) = match kind {
        DrawKind::Indexed {
            base_vertex,
            start_index,
            index_buffer,
        } => {
            let mode = registers.get(registers::PA_SU_SC_MODE_CNTL).unwrap_or(0);
            if mode & MULTI_PRIM_IB_ENA != 0 {
                return Err("primitive restart".to_owned());
            }
            let (values, wide) = read_indices(memory, index_buffer, start_index, count)?;
            let min = *values.iter().min().expect("count is not 0");
            let max = *values.iter().max().expect("count is not 0");
            let base = i64::from(base_vertex);
            let mut data = Vec::with_capacity(values.len() * if wide { 4 } else { 2 });
            for value in values {
                let value = value - min;
                match wide {
                    true => data.extend_from_slice(&value.to_le_bytes()),
                    false => data.extend_from_slice(&(value as u16).to_le_bytes()),
                }
            }
            (
                base + i64::from(min),
                base + i64::from(max),
                Some(Indices { wide, data }),
            )
        }
        DrawKind::Vertices { start } => (
            i64::from(start),
            i64::from(start) + i64::from(count) - 1,
            None,
        ),
        DrawKind::Immediate | DrawKind::ImmediateIndexed => unreachable!("vertices of their own"),
    };
    if first < 0 {
        return Err(format!("vertex {first}, before its buffer"));
    }

    let mut numbers: Vec<u16> = declaration.iter().map(|e| e.stream).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let mut streams = Vec::with_capacity(numbers.len());
    for number in numbers {
        let stream = usize::from(number);
        if stream >= device::STREAMS {
            return Err(format!("vertex stream {number}"));
        }
        let [address, size] = device::vertex_fetch(fetch_constants, stream);
        if address & 3 != 3 {
            return Err(format!("stream {number} with no vertex fetch constant"));
        }
        let endian = size & 3;
        if endian != 2 {
            return Err(format!("vertex buffers of endianness {endian}"));
        }
        let stride = 4 * u32::from(memory.load_u8(device + device::STREAM_STRIDES + stream as u32));
        let buffer_size = u64::from((size >> 2) & 0xFF_FFFF) * 4;
        let start = first as u64 * u64::from(stride);
        let len = (last - first + 1) as u64 * u64::from(stride);
        if len > MAX_STREAM_BYTES {
            return Err(format!("{len} bytes of vertices in one stream"));
        }
        if start >= buffer_size && len > 0 {
            return Err("vertices past the end of their buffer".to_owned());
        }
        let Some(base) = view_address(PHYSICAL_VIEW_64K, address & !3) else {
            return Err(format!("a vertex buffer at {:#010X}", address & !3));
        };
        // The last vertex may run past the buffer's end by the part of its
        // stride no element reads; what is past the end reads as 0.
        let mut data = vec![0; len as usize];
        let available = (buffer_size - start).min(len) as usize;
        memory.read_bytes(base + start as u32, &mut data[..available]);
        streams.push(Stream {
            number,
            stride,
            data,
        });
    }
    Ok(Input { streams, indices })
}

/// `count` indices of the index buffer object `buffer` from `start`, in
/// host order, and whether they are 32-bit.
fn read_indices(
    memory: &GuestMemory,
    buffer: u32,
    start: u32,
    count: u32,
) -> Result<(Vec<u32>, bool), String> {
    if buffer == 0 {
        return Err("no index buffer".to_owned());
    }
    let common = memory.load_u32(buffer);
    let address = memory.load_u32(buffer + device::INDEX_BUFFER_ADDRESS);
    let size = memory.load_u32(buffer + device::INDEX_BUFFER_SIZE);
    let wide = common & 0x8000_0000 != 0;
    let (unit, swap) = if wide { (4, 2) } else { (2, 1) };
    let endian = (common >> 29) & 3;
    if endian != swap {
        return Err(format!("{}-bit indices of endianness {endian}", unit * 8));
    }
    let end = (u64::from(start) + u64::from(count)) * unit as u64;
    if end > u64::from(size) {
        return Err("indices past the end of their buffer".to_owned());
    }
    let mut bytes = vec![0; count as usize * unit];
    memory.read_bytes(address + start * unit as u32, &mut bytes);
    let values = match wide {
        true => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_be_bytes(*b))
            .collect(),
        false => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u32::from(u16::from_be_bytes(*b)))
            .collect(),
    };
    Ok((values, wide))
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
