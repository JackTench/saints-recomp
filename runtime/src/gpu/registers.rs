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

/// Context registers: the state a draw is made with, which Direct3D keeps a
/// copy of in its device (see [`crate::d3d::device::Registers`]). Names and
/// fields are Xenia's; the values were checked against the intro movie's.
///
/// The render target: its pitch in pixels (bits 0-13) and samples a pixel
/// (bits 16-17: 1, 2 or 4).
pub const RB_SURFACE_INFO: u32 = 0x2000;
/// Colour target 0: where it starts in the EDRAM, in tiles (bits 0-11),
/// and its format (bits 16-19).
pub const RB_COLOR_INFO: u32 = 0x2001;
/// The depth target: bits 0-11 where it starts in the EDRAM, in tiles; bit
/// 16 its format, 0 for 24-bit fixed-point depth, 1 for 24-bit float
/// (both with 8 bits of stencil).
pub const RB_DEPTH_INFO: u32 = 0x2002;
/// Which of colour target 0's components are written, bits 0-3 (then 4-7
/// for target 1, and so on).
pub const RB_COLOR_MASK: u32 = 0x2104;
/// The blend constant, floats: red, green, blue, alpha.
pub const RB_BLEND_RED: u32 = 0x2105;
/// Stencil reference (bits 0-7), compare mask (8-15) and write mask
/// (16-23): for back faces, when RB_DEPTHCONTROL's bit 7 gives them their
/// own; and for front faces, or both.
pub const RB_STENCILREFMASK_BF: u32 = 0x210C;
pub const RB_STENCILREFMASK: u32 = 0x210D;
/// The alpha test's reference, a float from 0 to 1.
pub const RB_ALPHA_REF: u32 = 0x210E;
/// The viewport transform, floats: x scale and offset, y, then z.
pub const PA_CL_VPORT_XSCALE: u32 = 0x210F;
pub const PA_CL_VPORT_XOFFSET: u32 = 0x2110;
pub const PA_CL_VPORT_YSCALE: u32 = 0x2111;
pub const PA_CL_VPORT_YOFFSET: u32 = 0x2112;
pub const PA_CL_VPORT_ZSCALE: u32 = 0x2113;
pub const PA_CL_VPORT_ZOFFSET: u32 = 0x2114;
/// Depth and stencil: bit 0 stencil on, 1 depth test on, 2 depth write on,
/// 4-6 the depth function, 7 back faces' own stencil; then the stencil
/// function, fail, pass and depth-fail operations (3 bits each) from bit 8
/// for front faces and from bit 20 for back. Functions and operations
/// number as Vulkan's do.
pub const RB_DEPTHCONTROL: u32 = 0x2200;
/// Colour target 0's blend: source factor (bits 0-4), operation (5-7),
/// destination factor (8-12), then the same for alpha from bit 16.
pub const RB_BLENDCONTROL0: u32 = 0x2201;
/// The alpha test: function (bits 0-2, the GPU's compare order: never, less,
/// equal, less-equal, greater, not-equal, greater-equal, always) and enable
/// (bit 3).
pub const RB_COLORCONTROL: u32 = 0x2202;
/// Culling: front faces (bit 0), back faces (bit 1), and which winding is
/// the front (bit 2: 0 counter-clockwise, 1 clockwise).
pub const PA_SU_SC_MODE_CNTL: u32 = 0x2205;
/// The viewport mode: whether the viewport's x, y and z scale and offset
/// apply (bits 0-5). Direct3D sets all six, or none for screen-space
/// positions.
pub const PA_CL_VTE_CNTL: u32 = 0x2206;
/// What the EDRAM does with a draw, bits 0-2: 4 colour and depth, 5 depth
/// only, 6 copy (a resolve).
pub const RB_MODECONTROL: u32 = 0x2208;
/// Where `EVENT_WRITE_ZPD` writes an occlusion query's sample counts: a
/// physical address.
pub const RB_SAMPLE_COUNT_ADDR: u32 = 0x2325;

/// Where the CPU reaches register `index`.
pub const fn mmio_address(index: u32) -> u32 {
    MMIO_BASE + index * 4
}
