//! The GPU, as the video driver (Vd*) sets it up for Direct3D: its engines,
//! the ring buffer Direct3D writes commands to, the interrupt callback, and
//! the GPU's registers, which Direct3D also writes directly.
//!
//! Nothing draws yet. The registers are plain memory, so writes land and
//! reads give back what was written, and the driver calls only keep what
//! they are told, for the command processor that will read the ring.

use std::io;
use std::sync::Mutex;

use super::abi::imports;
use crate::memory::GuestMemory;

/// The GPU's registers, mapped where the game's code reaches them: register
/// `n` is the 32-bit word at `REGISTERS_BASE + n * 4`.
pub const REGISTERS_BASE: u32 = 0x7FC8_0000;
pub const REGISTERS_SIZE: u32 = 0x1_0000;

/// The size of the block `VdGetSystemCommandBuffer` fills in.
const SYSTEM_COMMAND_BUFFER_SIZE: u32 = 0x94;

/// How many words of the ring Direct3D leaves `VdSwap` to fill.
const SWAP_WORDS: u32 = 64;

/// A PM4 type-3 NOP packet's header, for `payload` words after it.
const fn pm4_nop(payload: u32) -> u32 {
    0xC000_0000 | ((payload - 1) << 16) | (0x10 << 8)
}

/// The first payload word of the NOP that `VdSwap` writes, marking it for
/// the command processor as a swap: "SWAP". The words after it are the front
/// buffer's address, its width and its height.
pub const SWAP_MARKER: u32 = u32::from_be_bytes(*b"SWAP");

/// What the driver calls have set up.
#[derive(Default)]
pub struct Gpu {
    state: Mutex<State>,
}

#[derive(Default, Debug)]
struct State {
    /// The interrupt callback and the argument it is called with.
    interrupt_callback: Option<(u32, u32)>,
    /// The ring buffer: physical address and size in bytes.
    ring: Option<(u32, u32)>,
    /// Where the GPU writes how far it has read the ring (physical address),
    /// and the driver's block size argument, a log2 whose unit is not yet
    /// known (nothing here writes back yet).
    read_pointer_write_back: Option<(u32, u32)>,
    /// Where Direct3D keeps the identifier of the system command buffer.
    system_command_buffer_id_address: u32,
    /// How many times `VdSwap` has been called.
    swaps: u64,
}

impl Gpu {
    /// Maps the GPU's registers, all zero.
    pub fn new(mem: &GuestMemory) -> io::Result<Gpu> {
        mem.commit(REGISTERS_BASE, REGISTERS_SIZE).map_err(|err| {
            io::Error::new(err.kind(), format!("mapping the GPU registers: {err}"))
        })?;
        Ok(Gpu::default())
    }
}

fn state() -> std::sync::MutexGuard<'static, State> {
    super::get().gpu.state.lock().unwrap()
}

imports! {
    /// Starts the GPU's engines, loading the command processor's microcode
    /// (`pfp`, `me`) if given. There is no microcode to load here; the
    /// command processor will be the runtime's own.
    fn VdInitializeEngines(cx, unknown: u32, callback: u32, callback_arg: u32, pfp: u32, me: u32) -> u32 {
        1
    }

    fn VdShutdownEngines(cx) {}

    /// The HSIO link to the GPU is trained at boot; it always succeeds here.
    fn VdIsHSIOTrainingSucceeded(cx) -> u32 {
        1
    }

    fn VdEnableDisableClockGating(cx, enabled: u32) {}

    /// Sets the function called on GPU interrupts, as
    /// `callback(source, user_data)`: source 0 for vertical blank, 1 for the
    /// command processor.
    fn VdSetGraphicsInterruptCallback(cx, callback: u32, user_data: u32) {
        state().interrupt_callback = (callback != 0).then_some((callback, user_data));
    }

    /// Gives the GPU its ring buffer: `2^(size_log2 + 3)` bytes at physical
    /// address `physical`.
    fn VdInitializeRingBuffer(cx, physical: u32, size_log2: u32) {
        state().ring = Some((physical, 1 << (size_log2 + 3)));
    }

    /// Asks the GPU to write how far it has read the ring to physical address
    /// `physical`, every block of `2^block_log2` units.
    fn VdEnableRingBufferRPtrWriteBack(cx, physical: u32, block_log2: u32) {
        state().read_pointer_write_back = Some((physical, block_log2));
    }

    fn VdSetSystemCommandBufferGpuIdentifierAddress(cx, address: u32) {
        state().system_command_buffer_id_address = address;
    }

    /// Fills in the system's command buffer for the coming swap: none here,
    /// so all zeros, and so is its identifier.
    fn VdGetSystemCommandBuffer(cx, buffer: u32, id_ptr: u32) {
        cx.mem.fill(buffer, SYSTEM_COMMAND_BUFFER_SIZE, 0);
        cx.mem.store_u32(id_ptr, 0);
    }

    /// Presents a frame: writes the 64 words of the ring Direct3D left at
    /// `ring_space`, which the GPU reads when it gets there, so that the
    /// frame shows after the commands drawing it. Here they are one NOP
    /// packet that carries [`SWAP_MARKER`] and the front buffer, for the
    /// command processor to find.
    fn VdSwap(
        cx,
        ring_space: u32,
        fetch_constant: u32,
        system_write_back: u32,
        system_command_buffer: u32,
        system_command_buffer_id: u32,
        front_buffer_ptr: u32,
        texture_format_ptr: u32,
        color_space_ptr: u32,
        width_ptr: u32,
        height_ptr: u32,
    ) {
        let front_buffer = cx.mem.load_u32(front_buffer_ptr);
        let width = cx.mem.load_u32(width_ptr);
        let height = cx.mem.load_u32(height_ptr);
        cx.mem.store_u32(ring_space, pm4_nop(SWAP_WORDS - 1));
        let payload = [SWAP_MARKER, front_buffer, width, height];
        for i in 1..SWAP_WORDS {
            let word = payload.get(i as usize - 1).copied().unwrap_or(0);
            cx.mem.store_u32(ring_space + i * 4, word);
        }
        let mut state = state();
        state.swaps += 1;
        if state.swaps == 1 {
            println!(
                "First frame: {width}x{height}, front buffer at {front_buffer:#010X}, \
                 format {}, color space {}",
                cx.mem.load_u32(texture_format_ptr),
                cx.mem.load_u32(color_space_ptr),
            );
        }
    }

    /// Tells the system's graphics clients (the guide, the scaler) of a
    /// display change; there are none here.
    fn VdCallGraphicsNotificationRoutines(cx, reason: u32, args: u32) -> u32 {
        0
    }

    /// Would keep the frame on screen through a switch to another title,
    /// handing back physical memory for the caller to free once it has
    /// (with `MmFreePhysicalMemory`). There is no other title: 0, nothing
    /// kept, nothing to free.
    fn VdPersistDisplay(cx, unknown: u32, memory_ptr: u32) -> u32 {
        0
    }

    /// Retrains the link to EDRAM: there is none here, so nothing to retrain.
    fn VdRetrainEDRAMWorker(cx, unknown: u32) -> u32 {
        0
    }

    /// Would write the commands for an EDRAM retrain into the buffer
    /// given; returns 0 for "none needed", which Direct3D takes to skip
    /// submitting them.
    fn VdRetrainEDRAM(
        cx,
        unknown0: u32,
        unknown1: u32,
        buffer_size: u32,
        unknown3: u32,
        unknown4: u32,
        unknown5: u32,
    ) -> u32 {
        0
    }

    /// Sets the display's mode; it is fixed here.
    fn VdSetDisplayMode(cx, flags: u32) -> u32 {
        0
    }

    /// Builds the commands that program the display scaler, and returns how
    /// many words they are; Direct3D then copies that many words into its
    /// command buffer from a buffer of its own, which it fills with NOPs
    /// first (and none of these arguments points at). With no scaler there
    /// are no commands: 0, so nothing is written and nothing copied.
    fn VdInitializeScalerCommandBuffer(
        cx,
        unknown0: u32,
        unknown1: u32,
        unknown2: u32,
        unknown3: u32,
        unknown4: u32,
        unknown5: u32,
        unknown6: u32,
        unknown7: u32,
        unknown8: u32,
        unknown9: u32,
    ) -> u32 {
        0
    }
}
