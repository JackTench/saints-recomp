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
//! Resolves (copies out of the GPU's EDRAM into a texture) are recorded as
//! commands of their own, with where they copy from and to.
//!
//! The game records most of its world into command buffers on worker
//! threads, each with a device of its own (see [`super::command_buffers`]),
//! and runs them on its main device. A recording device's commands are kept
//! aside, with where in its command buffer each was written; when the main
//! device runs a command buffer, the commands written inside it join the
//! frame there, in the order they were recorded. A command buffer sets all
//! the state it draws with (it inherits none: the masks it is run with are
//! all clear), so each command keeps the recording device's state.
//!
//! A draw's float constants are the device's copy of them, but for the
//! registers the game last loaded straight into the GPU (see
//! [`super::constants`]): those keep the values loaded until Direct3D
//! next sends that group of registers from its copy, as a flush of the
//! dirty ones does.
//!
//! What a draw does not carry yet: `BeginIndexedVertices`' indices and
//! vertices, and textures (their fetch constants are).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::device::{self, Registers, VertexElement};
use super::shaders::{ShaderSet, Stage};
use crate::gpu::registers;
use crate::kernel;
use crate::layout::{PHYSICAL_VIEW_64K, gpu_physical as physical, view_address};
use crate::memory::GuestMemory;

/// Frames a recorded command is kept for, waiting for its command buffer
/// to be run, before it is dropped as never run.
const RECORDED_FRAMES: u64 = 3;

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
    Clear(Box<Clear>),
    Draw(Box<Draw>),
    Resolve(Box<Resolve>),
}

/// `ClearF(flags, rect, colour, depth)`. It clears the stencil to 0: it
/// takes no stencil value, whatever is in the register a fifth argument
/// would be in.
#[derive(Debug)]
pub struct Clear {
    /// Bits 0-3 the four colour targets, 0x10 depth, 0x20 stencil.
    pub flags: u32,
    /// Left, top, right, bottom; None for the whole target.
    pub rect: Option<[i32; 4]>,
    pub colour: [f32; 4],
    pub depth: f32,
    /// The context registers at the clear, which say what it clears.
    pub registers: Registers,
}

/// `Resolve(flags, rect, texture, point, ..., colour)` (0x825D8490): copies
/// a rectangle of a render target (in the GPU's EDRAM) into a texture, and
/// may clear what it copied.
#[derive(Debug)]
pub struct Resolve {
    /// Bits 0-2 the source: colour target 0-3, or 4 for depth. 0x100
    /// clears the colour after, 0x200 the depth; with 0x2000 nothing is
    /// copied, only cleared.
    pub flags: u32,
    /// Left, top, right, bottom of the source; None for the whole texture.
    pub rect: Option<[i32; 4]>,
    /// Where in the texture the copy goes.
    pub point: [i32; 2],
    /// The texture's mip level (or the one `Resolve` takes in its place).
    pub level: u32,
    /// The texture's fetch constant, as its object holds it.
    pub texture: [u32; device::FETCH_WORDS],
    /// The colour cleared to.
    pub colour: [f32; 4],
    /// The depth cleared to. The stencil value `Resolve` takes is passed on
    /// the stack, and not read: it is taken to be 0.
    pub depth: f32,
    /// The context registers at the resolve, which say what it copies.
    pub registers: Registers,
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
    /// The bool constants, host order (see [`device::BOOL_CONSTANTS`]).
    pub bools: [u32; device::BOOL_WORDS],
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
static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

/// What is being captured.
#[derive(Default)]
struct Current {
    /// The frame, as the main device issues it.
    capture: Capture,
    /// Each device's last draw, whose vertices are still to be copied:
    /// written in place after `BeginVertices`.
    pending: HashMap<u32, Pending>,
    /// The devices that record command buffers.
    recording_devices: HashSet<u32>,
    /// What each recording device has recorded, waiting to be run.
    recorded: HashMap<u32, Vec<Recorded>>,
    /// Frames ended, for dropping what is recorded and never run.
    frame: u64,
    /// The float constants each device has loaded straight into the GPU
    /// and not sent from its copy since.
    loaded: HashMap<u32, Box<Loaded>>,
}

/// Float constants loaded straight into the GPU: vertex then pixel, each
/// register's value if it was loaded, in host order (x, y, z, w).
type Loaded = [[Option<[u32; 4]>; device::CONSTANT_REGISTERS]; 2];

/// Where a draw's vertices are being written, at guest address `data`.
struct Pending {
    data: u32,
    count: u32,
    stride: u32,
}

/// A command a recording device wrote into its command buffer.
struct Recorded {
    /// The physical address in the command buffer the device was at when it
    /// was recorded: where a clear or resolve was written, or just past a
    /// draw (draws are recorded once written; the end of a run counts as
    /// inside it).
    address: u32,
    /// The frame it was recorded in.
    frame: u64,
    command: Command,
}

impl Current {
    /// The last command `device` issued.
    fn last_of(&mut self, device: u32) -> Option<&mut Command> {
        match self.recording_devices.contains(&device) {
            true => self.recorded.get_mut(&device)?.last_mut().map(|r| &mut r.command),
            false => self.capture.commands.last_mut(),
        }
    }

    /// Copies `device`'s last draw's vertices, now that the game has
    /// written them.
    fn take_pending(&mut self, device: u32) {
        let Some(pending) = self.pending.remove(&device) else {
            return;
        };
        let Some(Command::Draw(draw)) = self.last_of(device) else {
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

    fn take_all_pending(&mut self) {
        let devices: Vec<u32> = self.pending.keys().copied().collect();
        for device in devices {
            self.take_pending(device);
        }
    }
}

/// `f` with what is being captured.
fn with_current<R>(f: impl FnOnce(&mut Current) -> R) -> R {
    f(CURRENT.lock().unwrap().get_or_insert_with(Current::default))
}

/// Starts capturing, from the next frame: called once there is a renderer.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Notes that `device` records command buffers rather than drawing: what
/// it issues waits for its command buffer to be run.
pub fn add_recording_device(device: u32) {
    with_current(|current| current.recording_devices.insert(device));
}

/// Adds a command `device` issued: to the frame, or to what a recording
/// device has recorded.
fn push(device: u32, command: Command) {
    with_current(|current| {
        current.take_pending(device);
        if !current.recording_devices.contains(&device) {
            current.capture.commands.push(command);
            return;
        }
        let memory = &kernel::get().memory;
        let address = physical(memory.load_u32(device + device::PUSH_WRITE));
        let frame = current.frame;
        current.recorded.entry(device).or_default().push(Recorded {
            address,
            frame,
            command,
        });
    });
}

/// Adds to the frame what was recorded into the command buffer `buffer`,
/// which the main device runs now (`RunCommandBuffer`, 0x825DA380).
pub fn run_command_buffer(buffer: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    // Its memory: a list of blocks of (physical address, size in words)
    // runs, as `RunCommandBuffer` writes them into indirect buffer packets.
    let mut runs = Vec::new();
    let mut block = memory.load_u32(buffer + device::COMMAND_BUFFER_BLOCKS);
    while block != 0 && runs.len() < 4096 {
        let count = memory.load_u32(block + 4).min(4096);
        for i in 1..=count {
            let address = physical(memory.load_u32(block + i * 8));
            let words = memory.load_u32(block + i * 8 + 4);
            runs.push((address, address.saturating_add(words.saturating_mul(4))));
        }
        block = memory.load_u32(block);
    }
    let inside = |address: u32| runs.iter().any(|&(start, end)| (start..=end).contains(&address));
    with_current(|current| {
        current.take_all_pending();
        let mut ran = Vec::new();
        for recorded in current.recorded.values_mut() {
            let (inside, outside) = std::mem::take(recorded)
                .into_iter()
                .partition(|r| inside(r.address));
            *recorded = outside;
            ran.extend(inside.into_iter().map(|r: Recorded| r.command));
        }
        current.capture.commands.extend(ran);
    });
}

/// Records that `device` loaded `count` float constants straight into the
/// GPU, from `address` (a virtual address) into ALU constant `first` and on:
/// vertex constants are 0-255, pixel constants 256-511.
pub fn load_constants(device: u32, first: u32, address: u32, count: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let mut words = vec![0; count as usize * 4];
    device::read_words(memory, address, &mut words);
    with_current(|current| {
        let loaded = current
            .loaded
            .entry(device)
            .or_insert_with(|| Box::new([[None; device::CONSTANT_REGISTERS]; 2]));
        for (register, value) in (first as usize..).zip(words.as_chunks::<4>().0) {
            let (stage, register) = (
                register / device::CONSTANT_REGISTERS,
                register % device::CONSTANT_REGISTERS,
            );
            if let Some(stage) = loaded.get_mut(stage) {
                stage[register] = Some(*value);
            }
        }
    });
}

/// The float constants' dirty masks on `device`, to hand to
/// [`constants_sent`] once a Direct3D call that may send them returns.
pub fn constants_dirty(device: u32) -> [u64; 2] {
    match enabled() {
        true => device::read_constants_dirty(&kernel::get().memory, device),
        false => [0; 2],
    }
}

/// Drops the loaded float constants that `device` has just sent from its
/// copy: the groups dirty before the call (`dirty`, from
/// [`constants_dirty`]) and clean now.
pub fn constants_sent(device: u32, dirty: [u64; 2]) {
    if !enabled() || dirty == [0; 2] {
        return;
    }
    let now = device::read_constants_dirty(&kernel::get().memory, device);
    with_current(|current| {
        let Some(loaded) = current.loaded.get_mut(&device) else {
            return;
        };
        forget_sent(loaded, [dirty[0] & !now[0], dirty[1] & !now[1]]);
    });
}

/// Drops the loaded constants in the groups `sent` marks (as the dirty
/// masks do), vertex then pixel.
fn forget_sent(loaded: &mut Loaded, sent: [u64; 2]) {
    for (stage, sent) in loaded.iter_mut().zip(sent) {
        for (group, registers) in stage
            .chunks_mut(device::CONSTANTS_PER_DIRTY_BIT)
            .enumerate()
        {
            if sent & (1 << (63 - group)) != 0 {
                registers.fill(None);
            }
        }
    }
}

/// Records a draw on `device`, with the device's state as it is now.
pub fn record_draw(device: u32, kind: DrawKind, primitive: u32, count: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let fetch_constants = device::read_fetch_constants(memory, device);
    let registers = Registers::read(memory, device);
    let mut bools = [0; device::BOOL_WORDS];
    device::read_words(memory, device + device::BOOL_CONSTANTS, &mut bools);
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
    let mut vertex_constants = device::read_constants(memory, device, device::VERTEX_CONSTANTS);
    let mut pixel_constants = device::read_constants(memory, device, device::PIXEL_CONSTANTS);
    with_current(|current| {
        let Some(loaded) = current.loaded.get(&device) else {
            return;
        };
        for (constants, loaded) in [&mut vertex_constants, &mut pixel_constants]
            .into_iter()
            .zip(loaded.iter())
        {
            for (register, loaded) in constants.iter_mut().zip(loaded) {
                if let Some(value) = loaded {
                    *register = *value;
                }
            }
        }
    });
    let draw = Draw {
        primitive,
        count,
        vertex_shader: ShaderSet::of(
            memory.load_u32(device + device::VERTEX_SHADER),
            Stage::Vertex,
        ),
        pixel_shader: ShaderSet::of(memory.load_u32(device + device::PIXEL_SHADER), Stage::Pixel),
        vertex_constants,
        pixel_constants,
        fetch_constants,
        bools,
        registers,
        declaration,
        input,
    };
    push(device, Command::Draw(Box::new(draw)));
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

/// Notes that `device`'s last draw (by `BeginVertices`) has its vertices,
/// `count` of `stride` bytes, written at guest address `data` after the
/// call; they are copied at the device's next event.
pub fn defer_vertices(device: u32, data: u32, count: u32, stride: u32) {
    if !enabled() || data == 0 {
        return;
    }
    with_current(|current| {
        current.pending.insert(
            device,
            Pending {
                data,
                count,
                stride,
            },
        )
    });
}

/// Four ints at `rect`, or None for a null pointer.
fn read_rect(memory: &GuestMemory, rect: u32) -> Option<[i32; 4]> {
    let mut words = [0; 4];
    (rect != 0).then(|| {
        device::read_words(memory, rect, &mut words);
        words.map(|word| word as i32)
    })
}

/// Four floats at `colour`, or black for a null pointer.
fn read_colour(memory: &GuestMemory, colour: u32) -> [f32; 4] {
    let mut words = [0; 4];
    if colour == 0 {
        return [0.0; 4];
    }
    device::read_words(memory, colour, &mut words);
    words.map(f32::from_bits)
}

/// Records `ClearF(flags, rect, colour, depth)` on `device`:
/// `rect` points to four ints, `colour` to four floats; either may be null.
pub fn record_clear(device: u32, flags: u32, rect: u32, colour: u32, depth: f32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let clear = Clear {
        flags,
        rect: read_rect(memory, rect),
        colour: read_colour(memory, colour),
        depth,
        registers: Registers::read(memory, device),
    };
    push(device, Command::Clear(Box::new(clear)));
}

/// Records `Resolve` on `device` into the texture object `texture`: `rect`
/// points to four ints (left, top, right, bottom), `point` to two (x, y),
/// `colour` to four floats; each may be null.
#[allow(
    clippy::too_many_arguments,
    reason = "Resolve's own arguments, as the hook has them"
)]
pub fn record_resolve(
    device: u32,
    flags: u32,
    rect: u32,
    texture: u32,
    point: u32,
    level: u32,
    colour: u32,
    depth: f32,
) {
    if !enabled() || texture == 0 {
        return;
    }
    let memory = &kernel::get().memory;
    let mut point_words = [0; 2];
    if point != 0 {
        device::read_words(memory, point, &mut point_words);
    }
    let mut fetch = [0; device::FETCH_WORDS];
    device::read_words(memory, texture + device::TEXTURE_FETCH, &mut fetch);
    // The texture object holds a virtual address; the GPU, and the fetch
    // constants of the draws that sample it, take the physical one.
    let base = physical(fetch[1] & !0xFFF);
    fetch[1] = (fetch[1] & 0xFFF) | base;
    let resolve = Resolve {
        flags,
        rect: read_rect(memory, rect),
        point: point_words.map(|word| word as i32),
        level,
        texture: fetch,
        colour: read_colour(memory, colour),
        depth,
        registers: Registers::read(memory, device),
    };
    push(device, Command::Resolve(Box::new(resolve)));
}

/// Ends the frame: the commands since the last, or None if capturing is off.
/// Called by `VdSwap`.
pub fn end_frame() -> Option<Arc<Capture>> {
    if !enabled() {
        return None;
    }
    Some(with_current(|current| {
        let main: Vec<u32> = current
            .pending
            .keys()
            .filter(|device| !current.recording_devices.contains(device))
            .copied()
            .collect();
        for device in main {
            current.take_pending(device);
        }
        current.frame += 1;
        let frame = current.frame;
        for recorded in current.recorded.values_mut() {
            recorded.retain(|r| r.frame + RECORDED_FRAMES > frame);
        }
        Arc::new(std::mem::take(&mut current.capture))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sent_groups_drop_the_registers_they_cover() {
        let mut loaded: Loaded = [[Some([1; 4]); device::CONSTANT_REGISTERS]; 2];
        // As SetPixelShaderConstantF(15, 3) marks them: c12-c19, pixel only.
        forget_sent(&mut loaded, [0, 3 << 59]);
        assert!(loaded[0].iter().all(Option::is_some));
        let dropped: Vec<usize> = (0..device::CONSTANT_REGISTERS)
            .filter(|&n| loaded[1][n].is_none())
            .collect();
        assert_eq!(dropped, (12..20).collect::<Vec<_>>());
        // The top bit is c0-c3, the bottom c252-c255.
        forget_sent(&mut loaded, [1 << 63 | 1, 0]);
        assert!(loaded[0][..4].iter().all(Option::is_none));
        assert!(loaded[0][4..252].iter().all(Option::is_some));
        assert!(loaded[0][252..].iter().all(Option::is_none));
    }
}
