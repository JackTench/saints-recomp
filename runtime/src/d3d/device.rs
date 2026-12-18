//! The game's Direct3D device: where it keeps the state a draw is made with,
//! and readers for it. Direct3D keeps its own copy of everything it sets
//! (shaders, constants, fetch constants, the GPU's context registers) and
//! writes the GPU's commands from that copy, so a draw's state can be read
//! straight from the device when the draw is issued.
//!
//! The offsets come from the D3D survey (Ghidra and the recompiled code) and
//! were checked against the running game; each says what it was seen as.

use crate::memory::GuestMemory;

/// Where Direct3D writes its next command: the push buffer's write
/// pointer (a virtual address), in the device's command buffer, or in the
/// command buffer a recording device records.
pub const PUSH_WRITE: u32 = 0x28;

/// A texture object's fetch constant, which `SetTexture` copies into the
/// device and `Resolve` writes the texture by.
pub const TEXTURE_FETCH: u32 = 0x1C;

/// A command buffer object's memory: a list of blocks, each its next
/// block, a count, then that many (physical address, size in words) runs
/// (read by `RunCommandBuffer`, 0x825DA380).
pub const COMMAND_BUFFER_BLOCKS: u32 = 0x74;

/// The vertex and pixel shader set: shader objects, or 0.
pub const VERTEX_SHADER: u32 = 0x3094;
pub const PIXEL_SHADER: u32 = 0x3090;

/// The float constants: 256 float4 a stage, register `n` at `+ n * 16`, as
/// `SetVertexShaderConstantF` (0x825D0D80) and `SetPixelShaderConstantF`
/// (0x825D0E90) store them.
pub const VERTEX_CONSTANTS: u32 = 0x700;
pub const PIXEL_CONSTANTS: u32 = 0x1700;
pub const CONSTANT_REGISTERS: usize = 256;

/// The float constants' dirty masks, vertex then pixel: 64 bits, the most
/// significant first, one per four registers (bit `63 - n / 4` for register
/// `n`). The setters set them; each draw path sends the registers they
/// mark from the copy above and clears them. 0x825D9C40 marks every group
/// but those a mask it is given excludes, which is how the game keeps the
/// ones it loads itself (see [`super::constants`]) from being written over.
pub const VERTEX_CONSTANTS_DIRTY: u32 = 0x00;
pub const PIXEL_CONSTANTS_DIRTY: u32 = 0x08;

/// Registers a float constant dirty bit covers.
pub const CONSTANTS_PER_DIRTY_BIT: usize = 4;

/// The bool constants, as the GPU takes them (registers 0x4900-0x4907):
/// 256 bits in 8 words, constant `n` in bit `n % 32` of word `n / 32`.
/// Vertex shaders use 0-127, pixel shaders 128-255. Direct3D's state flush
/// (0x825DB228, called with register 0x4900 from the draw paths) copies
/// them from here.
pub const BOOL_CONSTANTS: u32 = 0x2700;
pub const BOOL_WORDS: usize = 8;

/// The fetch constants, as the GPU takes them: 32 slots of 6 words, which
/// hold a texture's description, or three vertex buffers' (2 words each).
/// `SetTexture` (0x825CD488) copies a texture's into its slot; sampler
/// states change its filter and clamp fields in place.
pub const FETCH_CONSTANTS: u32 = 0x400;
pub const FETCH_SLOTS: usize = 32;
pub const FETCH_WORDS: usize = 6;

/// The vertex declaration set (an object): how many elements it has, and
/// where they start in it. The shader patcher 0x825DB738 reads both, and
/// they hold for the game's declarations and the one `SetFVF` (0x825D14A0)
/// builds in the device itself.
pub const VERTEX_DECLARATION: u32 = 0x2D20;
const DECLARATION_COUNT: u32 = 0x18;
const DECLARATION_ELEMENTS: u32 = 0x34;
/// More than D3D allows a declaration; a longer count is cut here.
const MAX_ELEMENTS: usize = 32;

/// The vertex streams: stream `n`'s buffer is in fetch constant 95 - n (two
/// words of the GPU's vertex fetch constant: address and type, then size
/// and endianness), and its stride, in words, is byte `n` of the array at
/// `STREAM_STRIDES`. The shader patcher (0x825DB738, from 0x825DC108)
/// writes both into each vertex fetch.
pub const STREAM_STRIDES: u32 = 0x2FF0;
pub const STREAMS: usize = 16;
const LAST_VERTEX_FETCH: usize = 95;

/// The index buffer set (an object): its first word's bit 31 says 32-bit
/// indices and bits 29-30 their endianness; its address (a virtual one) and
/// size in bytes follow, as `DrawIndexedVertices` (0x825D2478) reads them.
pub const INDEX_BUFFER: u32 = 0x2F94;
pub const INDEX_BUFFER_ADDRESS: u32 = 0x18;
pub const INDEX_BUFFER_SIZE: u32 = 0x1C;

/// The device's copy of the GPU's context registers, in blocks: the first
/// register, how many, and where the copy is in the device. These are the
/// blocks Direct3D flushes to the GPU before a draw or clear (0x825DB228,
/// called from `Clear` at 0x825D7620 with each block's dirty mask).
const REGISTER_BLOCKS: [(u32, usize, u32); 6] = [
    (0x2000, 16, 0x2800), // render target surface, colour and depth info, scissor
    (0x2100, 21, 0x284C), // alpha reference, viewport scale and offset
    (0x2180, 5, 0x28A0),
    (0x2200, 12, 0x28B4), // depth, blend, colour control, clip, cull, viewport mode
    (0x2280, 21, 0x28E4),
    (0x2300, 38, 0x2938),
];

/// How many registers [`Registers`] holds.
const REGISTER_COUNT: usize = {
    let mut count = 0;
    let mut i = 0;
    while i < REGISTER_BLOCKS.len() {
        count += REGISTER_BLOCKS[i].1;
        i += 1;
    }
    count
};

/// Reads `out.len()` big-endian words from `address` into host order.
pub fn read_words(memory: &GuestMemory, address: u32, out: &mut [u32]) {
    let mut bytes = vec![0; out.len() * 4];
    memory.read_bytes(address, &mut bytes);
    for (word, bytes) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
}

/// The float constants' dirty masks: vertex, then pixel.
pub fn read_constants_dirty(memory: &GuestMemory, device: u32) -> [u64; 2] {
    [
        memory.load_u64(device + VERTEX_CONSTANTS_DIRTY),
        memory.load_u64(device + PIXEL_CONSTANTS_DIRTY),
    ]
}

/// A stage's float constants, as raw bits in host order (x, y, z, w).
pub fn read_constants(
    memory: &GuestMemory,
    device: u32,
    stage_offset: u32,
) -> Box<[[u32; 4]; CONSTANT_REGISTERS]> {
    let mut words = [0; CONSTANT_REGISTERS * 4];
    read_words(memory, device + stage_offset, &mut words);
    let mut constants = Box::new([[0; 4]; CONSTANT_REGISTERS]);
    for (register, words) in constants.iter_mut().zip(words.as_chunks::<4>().0) {
        *register = *words;
    }
    constants
}

/// Stream `stream`'s vertex fetch constant (two words) in `fetch_constants`.
pub fn vertex_fetch(fetch_constants: &[[u32; FETCH_WORDS]; FETCH_SLOTS], stream: usize) -> [u32; 2] {
    let constant = LAST_VERTEX_FETCH - stream;
    let slot = &fetch_constants[constant / 3];
    let at = (constant % 3) * 2;
    [slot[at], slot[at + 1]]
}

pub fn read_fetch_constants(
    memory: &GuestMemory,
    device: u32,
) -> [[u32; FETCH_WORDS]; FETCH_SLOTS] {
    let mut words = [0; FETCH_SLOTS * FETCH_WORDS];
    read_words(memory, device + FETCH_CONSTANTS, &mut words);
    let mut slots = [[0; FETCH_WORDS]; FETCH_SLOTS];
    for (slot, words) in slots.iter_mut().zip(words.as_chunks::<FETCH_WORDS>().0) {
        *slot = *words;
    }
    slots
}

/// The context registers the device keeps, as they were at a draw.
#[derive(Clone, Debug)]
pub struct Registers {
    /// In [`REGISTER_BLOCKS`] order.
    values: [u32; REGISTER_COUNT],
}

impl Registers {
    pub fn read(memory: &GuestMemory, device: u32) -> Registers {
        let mut values = [0; REGISTER_COUNT];
        let mut at = 0;
        for (_, count, offset) in REGISTER_BLOCKS {
            read_words(memory, device + offset, &mut values[at..at + count]);
            at += count;
        }
        Registers { values }
    }

    /// Register `index`'s value, if the device keeps it.
    pub fn get(&self, index: u32) -> Option<u32> {
        position(index).map(|at| self.values[at])
    }

    /// Registers all 0 but `values` (index, value), for tests.
    #[cfg(test)]
    pub fn with(values: &[(u32, u32)]) -> Registers {
        let mut registers = Registers {
            values: [0; REGISTER_COUNT],
        };
        for &(index, value) in values {
            registers.values[position(index).expect("a register the device keeps")] = value;
        }
        registers
    }
}

/// Where register `index` is in [`Registers::values`], if the device keeps
/// it.
fn position(index: u32) -> Option<usize> {
    let mut at = 0;
    for (first, count, _) in REGISTER_BLOCKS {
        let offset = index.wrapping_sub(first) as usize;
        if offset < count {
            return Some(at + offset);
        }
        at += count;
    }
    None
}

/// One element of a vertex declaration (`D3DVERTEXELEMENT9`, 12 bytes on
/// the console: stream and offset, type, then method, usage, usage index
/// and a pad byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexElement {
    pub stream: u16,
    pub offset: u16,
    /// `D3DDECLTYPE`, which on the console is a GPU vertex format: the
    /// format itself in the low 6 bits (0x39 float3, 0x25 float2, ...),
    /// signedness and normalisation above.
    pub kind: u32,
    pub method: u8,
    /// `D3DDECLUSAGE` (0 position, 5 texture coordinate, ...).
    pub usage: u8,
    pub usage_index: u8,
}

/// The end of a declaration: stream 0xFF.
const END_STREAM: u16 = 0xFF;

/// The elements of a declaration, from its element words, up to its end
/// if it has one (the device's count says where it ends).
pub fn parse_elements(words: &[u32]) -> Vec<VertexElement> {
    words
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[place, kind, usage]| VertexElement {
            stream: (place >> 16) as u16,
            offset: place as u16,
            kind,
            method: (usage >> 24) as u8,
            usage: (usage >> 16) as u8,
            usage_index: (usage >> 8) as u8,
        })
        .take_while(|element| element.stream != END_STREAM)
        .collect()
}

/// The vertex declaration set on the device: its elements, or none if no
/// declaration is set.
pub fn read_declaration(memory: &GuestMemory, device: u32) -> Vec<VertexElement> {
    let declaration = memory.load_u32(device + VERTEX_DECLARATION);
    if declaration == 0 {
        return Vec::new();
    }
    let count = (memory.load_u32(declaration + DECLARATION_COUNT) as usize).min(MAX_ELEMENTS);
    let mut words = vec![0; count * 3];
    read_words(memory, declaration + DECLARATION_ELEMENTS, &mut words);
    parse_elements(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fvf_declaration_parses() {
        // The words SetFVF(XYZ | TEX1) left in the device, from its elements
        // on, as read in the running game.
        let words = [
            0x0000_0000,
            0x002A_23B9,
            0x0000_0000,
            0x0000_000C,
            0x002C_23A5,
            0x0005_00FF,
            0x00FF_0000,
            0xFFFF_FFFF,
            0x0000_0000,
        ];
        let elements = parse_elements(&words);
        assert_eq!(elements.len(), 2);
        assert_eq!(
            (
                elements[0].offset,
                elements[0].kind & 0x3F,
                elements[0].usage
            ),
            (0, 0x39, 0)
        );
        assert_eq!(
            (
                elements[1].offset,
                elements[1].kind & 0x3F,
                elements[1].usage
            ),
            (12, 0x25, 5)
        );
    }

    #[test]
    fn streams_count_down_from_the_last_vertex_fetch_constant() {
        let mut slots = [[0; FETCH_WORDS]; FETCH_SLOTS];
        // As seen at a draw: stream 0's buffer in slot 31's last two words.
        slots[31] = [1, 0, 1, 0, 0x0DC6_65C3, 0x1000_4262];
        slots[30][2..4].copy_from_slice(&[0x0F29_5EA3, 0x102F_6162]);
        assert_eq!(vertex_fetch(&slots, 0), [0x0DC6_65C3, 0x1000_4262]);
        assert_eq!(vertex_fetch(&slots, 1), [1, 0]);
        assert_eq!(vertex_fetch(&slots, 4), [0x0F29_5EA3, 0x102F_6162]);
    }

    #[test]
    fn registers_are_found_in_their_blocks() {
        assert_eq!(REGISTER_COUNT, 113);
        let mut registers = Registers {
            values: [0; REGISTER_COUNT],
        };
        for (i, value) in registers.values.iter_mut().enumerate() {
            *value = i as u32;
        }
        assert_eq!(registers.get(0x2000), Some(0));
        assert_eq!(registers.get(0x200F), Some(15));
        assert_eq!(registers.get(0x2010), None);
        assert_eq!(registers.get(0x2100), Some(16));
        // PA_CL_VTE_CNTL: the 4th block's 7th.
        assert_eq!(registers.get(0x2206), Some(16 + 21 + 5 + 6));
        assert_eq!(registers.get(0x2325), Some(112));
        assert_eq!(registers.get(0x2326), None);
    }
}
