//! The GPU's registers: 32-bit, by index.
//!
//! The first 0x4000 are mapped for the CPU at [`MMIO_BASE`], register `n` at
//! `MMIO_BASE + n * 4`, which Direct3D both writes directly and has the
//! command processor write through packets: one register file, as on the
//! console. The rest (the shader constants, from 0x4000) only the command
//! processor reaches.
//!
//! The indices here are checked against the packets Direct3D builds.

/// Where the CPU reaches the registers, and how many it reaches.
pub const MMIO_BASE: u32 = 0x7FC8_0000;
pub const MMIO_SIZE: u32 = 0x1_0000;
pub const MMIO_COUNT: u32 = MMIO_SIZE / 4;

/// How many registers there are to address: type-0 packets give 15-bit
/// indices.
pub const COUNT: u32 = 0x8000;

/// How far the command processor has read the ring, in words.
pub const CP_RB_RPTR: u32 = 0x01C4;
/// How far the CPU has written the ring, in words: Direct3D's kick-off
/// stores it after writing the packets before it.
pub const CP_RB_WPTR: u32 = 0x01C5;

/// Which of the scratch registers are written back to memory when written
/// (bits 0-7), and in what byte order (bits 16-17, see
/// [`super::pm4::Endian`]).
pub const SCRATCH_UMSK: u32 = 0x01DC;
/// The physical address scratch register `n` is written back to, plus
/// `n * 4`.
pub const SCRATCH_ADDR: u32 = 0x01DD;
/// The first of the 8 scratch registers.
pub const SCRATCH_REG0: u32 = 0x0578;
pub const SCRATCH_COUNT: u32 = 8;

/// The GPU's window onto CPU memory (see crate::layout::GPU_WINDOW_BASE):
/// GPU addresses `start..start + size` are CPU addresses from the CPU base.
/// Their names and meanings are inferred from the values Direct3D sets
/// (0xC0100000, 0x07F00000, 0xC0000000, 0x00100000): the end, the CPU base
/// shifted right by 4, the start, and the size.
pub const GPU_WINDOW_END: u32 = 0x0A02;
pub const GPU_WINDOW_CPU_BASE: u32 = 0x0A03;
pub const GPU_WINDOW_START: u32 = 0x0A04;
pub const GPU_WINDOW_SIZE: u32 = 0x0A05;

/// What raised a GPU interrupt, as Direct3D's interrupt handler reads it: it
/// takes a vblank interrupt for one only with bit 0 set. Xenia reads it as 1
/// always, and so does the runtime, which raises no other kind yet.
pub const INTERRUPT_STATUS: u32 = 0x1951;

/// Where the CPU reaches register `index`.
pub const fn mmio_address(index: u32) -> u32 {
    MMIO_BASE + index * 4
}
