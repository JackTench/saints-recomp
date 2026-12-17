//! The command processor: a thread that reads the ring buffer as far as
//! the CPU has written it (`CP_RB_WPTR`), carries out its packets, following
//! the indirect buffers they point to, and reports how far it has read.
//!
//! It carries out what the CPU can see or wait on: register writes (with
//! scratch-register write-back), memory writes, waits, fences
//! (`EVENT_WRITE_SHD`), and the read pointer. Drawing and the GPU's own
//! state loads are skipped: nothing draws yet. A packet it does not know
//! stops the program, naming it, as do addresses it cannot follow.
//!
//! Each frame is shown at a vertical blank (see [`super::vblank`]): at a
//! frame's swap the command processor waits for a vblank after the one the
//! frame before went out at, so it reads at most one frame a vblank. The
//! fences after the swap wait with it, which holds Direct3D, and the game,
//! to the display's rate, as on the console.
//!
//! An `INTERRUPT` packet raises the command processor's interrupt at once,
//! on this thread, through the handler it is run with: the video driver's
//! (`kernel::gpu`), which calls the game's interrupt callback. So the thread
//! is a guest thread of the runtime's own, which can call guest code.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::pm4::{Endian, Header, SWAP_MARKER, opcode, split_address};
use super::registers::{self as reg, mmio_address};
use super::registers::{COUNT, MMIO_COUNT};
use super::vblank;
use crate::layout::{GPU_WINDOW_BASE, GPU_WINDOW_SIZE, PHYSICAL_VIEW_64K, view_address};
use crate::memory::GuestMemory;

/// How long the command processor sleeps when the ring is empty, or a wait
/// is not yet satisfied.
const IDLE: Duration = Duration::from_micros(100);

/// After how long an unsatisfied wait is reported (once; it keeps waiting).
const SLOW_WAIT: Duration = Duration::from_secs(2);

/// How deep indirect buffers may call one another: the ring calls the first
/// level, which may call a second.
const MAX_INDIRECT_DEPTH: u32 = 2;

/// `EVENT_WRITE_SHD` initiator bit: write the GPU's clock, not the value.
const EVENT_WRITE_CLOCK: u32 = 0x8000_0000;

/// What `EVENT_WRITE_EXT` reports was drawn, in 16-bit values: min x, max
/// x, min y, max y (in units of 8 pixels), min z, max z. Nothing here
/// measures it, so it is the whole of the largest screen, as in Xenia.
const SCREEN_EXTENTS: [u16; 6] = [0, 2560 >> 3, 0, 2560 >> 3, 0, 1];

/// An occlusion query's sample counts, as `EVENT_WRITE_ZPD` writes them:
/// eight little-endian words, total, z-fail, z-pass and stencil-fail, two
/// halves (A, B) of each.
mod sample_counts {
    pub const SIZE: u32 = 32;
    pub const TOTAL_A: u32 = 0x00;
    pub const ZFAIL_A: u32 = 0x08;
    pub const ZFAIL_B: u32 = 0x0C;
    pub const ZPASS_A: u32 = 0x10;
    pub const ZPASS_B: u32 = 0x14;
    /// What Direct3D stores (big-endian) in both halves of the z-pass (or,
    /// in older versions, z-fail) counts to mark a query's end.
    pub const QUERY_ENDED: u32 = 0xFFFF_FEED;
    /// The samples every query reports passed, as in Xenia: nothing here
    /// counts them, and "visible" hides nothing that should be drawn.
    pub const FAKE_PASSED: u32 = 1000;
}

/// `WAIT_REG_MEM` / `COND_WRITE` wait-info bits.
const WAIT_MEMORY: u32 = 0x10;
const COND_WRITE_MEMORY: u32 = 0x100;

/// What the command processor shares with the video driver calls.
#[derive(Default)]
pub struct Shared {
    /// Where to write the read pointer, a physical address, once enabled.
    read_pointer_write_back: Mutex<Option<u32>>,
    /// How many swaps the command processor has reached.
    frames: AtomicU64,
}

impl Shared {
    pub fn set_read_pointer_write_back(&self, physical: u32) {
        *self.read_pointer_write_back.lock().unwrap() = Some(physical);
    }

    #[allow(dead_code, reason = "for the presenter, which is not written yet")]
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }
}

/// Runs the command processor, on this thread, on the ring of `size` bytes
/// at physical address `physical`. `interrupt` raises its interrupt on the
/// CPU it is given (0-5).
pub fn run(
    mem: &'static GuestMemory,
    physical: u32,
    size: u32,
    shared: Arc<Shared>,
    interrupt: impl FnMut(u32),
) -> ! {
    CommandProcessor::new(mem, physical, size, shared, Box::new(interrupt)).run()
}

/// How many CPUs an `INTERRUPT` packet's mask covers: the console's six
/// hardware threads.
const CPUS: u32 = 6;

struct CommandProcessor<'a> {
    mem: &'static GuestMemory,
    /// The ring's guest address, and its size in words minus one.
    ring: u32,
    ring_mask: u32,
    /// How far the ring has been read, in words.
    read_index: u32,
    /// Registers from `MMIO_COUNT` on: the rest are in guest memory.
    upper_registers: Vec<u32>,
    /// The bin mask and select, for predicated packets.
    bin_mask: u64,
    bin_select: u64,
    started: Instant,
    shared: Arc<Shared>,
    /// The packet being carried out, and where it is, for messages.
    packet: Option<(u32, Position)>,
    /// The vblank the last frame was shown at.
    shown_at: u64,
    /// Raises the interrupt on a CPU.
    interrupt: Box<dyn FnMut(u32) + 'a>,
}

/// Where packets are read from: the ring (wrapping) or an indirect buffer.
struct Reader {
    /// Guest address of word 0.
    base: u32,
    /// Word indices are masked by this: the ring's size minus one, or all
    /// ones for an indirect buffer.
    mask: u32,
    index: u32,
    /// Words left before the end.
    remaining: u32,
    /// The physical address of an indirect buffer; None for the ring.
    indirect: Option<u32>,
}

impl Reader {
    fn has_more(&self) -> bool {
        self.remaining > 0
    }

    fn read(&mut self, mem: &GuestMemory) -> u32 {
        assert!(self.remaining > 0, "read past the end of a command buffer");
        let word = mem.load_u32(self.base + (self.index & self.mask) * 4);
        self.index = self.index.wrapping_add(1);
        self.remaining -= 1;
        word
    }

    fn read_n(&mut self, mem: &GuestMemory, n: u32) -> Vec<u32> {
        (0..n).map(|_| self.read(mem)).collect()
    }

    fn skip(&mut self, n: u32) {
        self.index = self.index.wrapping_add(n);
        self.remaining -= n;
    }

    /// Where the next word is, for messages.
    fn position(&self) -> Position {
        Position {
            indirect: self.indirect,
            word: self.index & self.mask,
        }
    }
}

/// Where a packet is: a word of the ring or of an indirect buffer.
#[derive(Clone, Copy)]
struct Position {
    indirect: Option<u32>,
    word: u32,
}

impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.indirect {
            None => write!(f, "the ring at word {:#X}", self.word),
            Some(physical) => write!(
                f,
                "the indirect buffer at physical {physical:#010X}, word {:#X}",
                self.word
            ),
        }
    }
}

/// Stops the program on something the command processor cannot do.
fn fail(what: std::fmt::Arguments) -> ! {
    eprintln!("error: GPU command processor: {what}");
    std::process::abort();
}

/// Whether `value` (masked) compares with `reference` as `function` asks:
/// the low three bits of a wait's info.
fn compare(function: u32, value: u32, reference: u32) -> bool {
    match function & 7 {
        0 => false,
        1 => value < reference,
        2 => value <= reference,
        3 => value == reference,
        4 => value != reference,
        5 => value >= reference,
        6 => value > reference,
        _ => true,
    }
}

impl<'a> CommandProcessor<'a> {
    fn new(
        mem: &'static GuestMemory,
        physical: u32,
        size: u32,
        shared: Arc<Shared>,
        interrupt: Box<dyn FnMut(u32) + 'a>,
    ) -> Self {
        CommandProcessor {
            mem,
            ring: view_address(PHYSICAL_VIEW_64K, physical).unwrap_or_else(|| {
                fail(format_args!(
                    "the ring's physical address {physical:#010X} is out of range"
                ))
            }),
            ring_mask: size / 4 - 1,
            read_index: 0,
            upper_registers: vec![0; (COUNT - MMIO_COUNT) as usize],
            bin_mask: u64::MAX,
            bin_select: u64::MAX,
            started: Instant::now(),
            shared,
            packet: None,
            shown_at: 0,
            interrupt,
        }
    }

    /// Stops the program on something the command processor cannot do in
    /// the packet it is carrying out.
    fn fail(&self, what: std::fmt::Arguments) -> ! {
        match self.packet {
            Some((header, at)) => fail(format_args!("{what}, in packet {header:#010X} in {at}")),
            None => fail(what),
        }
    }

    /// The guest address of a GPU address: one in the GPU's window onto CPU
    /// memory, or a physical address.
    fn guest_address(&self, address: u32) -> u32 {
        let start = self.register(reg::GPU_WINDOW_START);
        let size = self.register(reg::GPU_WINDOW_SIZE);
        if address.wrapping_sub(start) < size {
            let cpu_base = self.register(reg::GPU_WINDOW_CPU_BASE) << 4;
            if start.wrapping_add(size) != self.register(reg::GPU_WINDOW_END)
                || cpu_base != GPU_WINDOW_BASE
                || size > GPU_WINDOW_SIZE
            {
                self.fail(format_args!(
                    "the GPU's window is set up as not understood: start {start:#010X}, size {size:#X}, \
                     end {:#010X}, CPU base {cpu_base:#010X}",
                    self.register(reg::GPU_WINDOW_END)
                ));
            }
            return cpu_base + (address - start);
        }
        view_address(PHYSICAL_VIEW_64K, address).unwrap_or_else(|| {
            self.fail(format_args!(
                "GPU address {address:#010X} is neither physical nor in the window"
            ))
        })
    }

    fn run(&mut self) -> ! {
        loop {
            if !self.process_ring() {
                std::thread::sleep(IDLE);
            }
        }
    }

    /// Carries out the ring's packets up to where the CPU has written it, and
    /// reports how far it has read. Returns whether there were any.
    fn process_ring(&mut self) -> bool {
        let write_pointer = self.mem.atomic_u32(mmio_address(reg::CP_RB_WPTR));
        let write_index = u32::from_be(write_pointer.load(Ordering::Acquire)) & self.ring_mask;
        if write_index == self.read_index {
            return false;
        }
        let mut reader = Reader {
            base: self.ring,
            mask: self.ring_mask,
            index: self.read_index,
            remaining: write_index.wrapping_sub(self.read_index) & self.ring_mask,
            indirect: None,
        };
        self.execute(&mut reader, 0);
        self.packet = None;
        self.read_index = write_index;
        self.write_register(reg::CP_RB_RPTR, write_index);
        let write_back = *self.shared.read_pointer_write_back.lock().unwrap();
        if let Some(physical) = write_back {
            self.mem
                .atomic_u32(self.guest_address(physical))
                .store(write_index.to_be(), Ordering::Release);
        }
        true
    }

    /// Carries out every packet in `reader`.
    fn execute(&mut self, reader: &mut Reader, depth: u32) {
        while reader.has_more() {
            let at = reader.position();
            let word = reader.read(self.mem);
            let header = Header::decode(word);
            self.packet = Some((word, at));
            if header.words() > reader.remaining {
                self.fail(format_args!("the packet runs past the end of its buffer"));
            }
            match header {
                Header::Type0 {
                    base,
                    count,
                    one_register,
                } => {
                    for i in 0..count {
                        let value = reader.read(self.mem);
                        self.write_register(if one_register { base } else { base + i }, value);
                    }
                }
                Header::Type1 { first, second } => {
                    let (a, b) = (reader.read(self.mem), reader.read(self.mem));
                    self.write_register(first, a);
                    self.write_register(second, b);
                }
                Header::Type2 => {}
                Header::Type3 {
                    opcode,
                    count,
                    predicated,
                } => {
                    if predicated && self.bin_mask & self.bin_select == 0 {
                        reader.skip(count);
                    } else {
                        self.execute_type3(reader, opcode, count, depth, word, at);
                    }
                }
            }
        }
    }

    fn execute_type3(
        &mut self,
        reader: &mut Reader,
        op: u8,
        count: u32,
        depth: u32,
        header: u32,
        at: Position,
    ) {
        match op {
            opcode::NOP => {
                let words = reader.read_n(self.mem, count);
                if words.first() == Some(&SWAP_MARKER) {
                    self.swap();
                }
            }
            opcode::INDIRECT_BUFFER | opcode::INDIRECT_BUFFER_PFD => {
                let words = reader.read_n(self.mem, count);
                if depth >= MAX_INDIRECT_DEPTH {
                    self.fail(format_args!(
                        "indirect buffers nest deeper than {MAX_INDIRECT_DEPTH}"
                    ));
                }
                let physical = words[0] & !3;
                let mut indirect = Reader {
                    base: self.guest_address(physical),
                    mask: u32::MAX,
                    index: 0,
                    remaining: words[1] & 0xF_FFFF,
                    indirect: Some(physical),
                };
                self.execute(&mut indirect, depth + 1);
                self.packet = Some((header, at));
            }
            opcode::WAIT_REG_MEM => {
                let words = reader.read_n(self.mem, count);
                let (info, address, reference, mask) = (words[0], words[1], words[2], words[3]);
                let since = Instant::now();
                let mut reported = false;
                while !compare(
                    info,
                    self.poll(info & WAIT_MEMORY != 0, address) & mask,
                    reference,
                ) {
                    if !reported && since.elapsed() >= SLOW_WAIT {
                        reported = true;
                        eprintln!(
                            "warning: GPU command processor: still waiting, in {at}, for {} {address:#X} \
                             (masked {mask:#010X}) to compare {} with {reference:#010X}; it is {:#010X}",
                            if info & WAIT_MEMORY != 0 {
                                "memory"
                            } else {
                                "register"
                            },
                            info & 7,
                            self.poll(info & WAIT_MEMORY != 0, address),
                        );
                    }
                    std::thread::sleep(IDLE);
                }
            }
            opcode::COND_WRITE => {
                let words = reader.read_n(self.mem, count);
                let (info, address, reference, mask) = (words[0], words[1], words[2], words[3]);
                let (target, data) = (words[4], words[5]);
                if compare(
                    info,
                    self.poll(info & WAIT_MEMORY != 0, address) & mask,
                    reference,
                ) {
                    if info & COND_WRITE_MEMORY != 0 {
                        self.write_memory(target, data);
                    } else {
                        self.write_register(target, data);
                    }
                }
            }
            opcode::REG_RMW => {
                let words = reader.read_n(self.mem, count);
                let (info, and_mask, or_mask) = (words[0], words[1], words[2]);
                let index = info & 0x1FFF;
                let mut value = self.register(index);
                value &= if info & 0x8000_0000 != 0 {
                    self.register(and_mask & 0x1FFF)
                } else {
                    and_mask
                };
                value |= if info & 0x4000_0000 != 0 {
                    self.register(or_mask & 0x1FFF)
                } else {
                    or_mask
                };
                self.write_register(index, value);
            }
            opcode::REG_TO_MEM => {
                let words = reader.read_n(self.mem, count);
                let value = self.register(words[0]);
                self.write_memory(words[1], value);
            }
            opcode::MEM_WRITE => {
                let words = reader.read_n(self.mem, count);
                let (physical, endian) = split_address(words[0]);
                for (i, &value) in words[1..].iter().enumerate() {
                    self.mem.store_u32(
                        self.guest_address(physical + i as u32 * 4),
                        endian.write_guest(value),
                    );
                }
            }
            opcode::EVENT_WRITE_SHD => {
                let words = reader.read_n(self.mem, count);
                let (initiator, address, value) = (words[0], words[1], words[2]);
                let value = if initiator & EVENT_WRITE_CLOCK != 0 {
                    self.clock()
                } else {
                    value
                };
                self.write_memory(address, value);
            }
            opcode::EVENT_WRITE_EXT => {
                let words = reader.read_n(self.mem, count);
                // The GPU's words are little-endian: the first value of a
                // pair is its low half. Offsets keep the address's endian
                // bits.
                for (i, pair) in (0u32..).zip(SCREEN_EXTENTS.chunks_exact(2)) {
                    let value = u32::from(pair[0]) | u32::from(pair[1]) << 16;
                    self.write_memory(words[1] + 4 * i, value);
                }
            }
            opcode::EVENT_WRITE_ZPD => {
                reader.skip(count);
                self.write_sample_counts();
            }
            opcode::SET_CONSTANT => {
                let words = reader.read_n(self.mem, count);
                let base = self.constant_base(words[0]);
                for (i, &value) in words[1..].iter().enumerate() {
                    self.write_register(base + i as u32, value);
                }
            }
            opcode::SET_CONSTANT2 => {
                let words = reader.read_n(self.mem, count);
                let base = words[0] & 0xFFFF;
                for (i, &value) in words[1..].iter().enumerate() {
                    self.write_register(base + i as u32, value);
                }
            }
            opcode::LOAD_ALU_CONSTANT => {
                let words = reader.read_n(self.mem, count);
                let source = self.guest_address(words[0] & 0x3FFF_FFFF);
                let base = self.constant_base(words[1]);
                for i in 0..words[2] & 0xFFF {
                    let value = self.mem.load_u32(source + i * 4);
                    self.write_register(base + i, value);
                }
            }
            opcode::SET_BIN_MASK_LO
            | opcode::SET_BIN_MASK_HI
            | opcode::SET_BIN_SELECT_LO
            | opcode::SET_BIN_SELECT_HI => {
                let value = reader.read(self.mem) as u64;
                reader.skip(count - 1);
                let (target, shift) = match op {
                    opcode::SET_BIN_MASK_LO => (&mut self.bin_mask, 0),
                    opcode::SET_BIN_MASK_HI => (&mut self.bin_mask, 32),
                    opcode::SET_BIN_SELECT_LO => (&mut self.bin_select, 0),
                    _ => (&mut self.bin_select, 32),
                };
                *target = (*target & !(0xFFFF_FFFF << shift)) | (value << shift);
            }
            // Nothing for the CPU to see: drawing, the GPU's own state and
            // shaders, and waits on work that is done before the next packet
            // here anyway.
            opcode::INTERRUPT => {
                let mask = reader.read(self.mem);
                reader.skip(count - 1);
                for cpu in (0..CPUS).filter(|cpu| mask & (1 << cpu) != 0) {
                    (self.interrupt)(cpu);
                }
            }
            opcode::ME_INIT
            | opcode::DRAW_INDX
            | opcode::DRAW_INDX_2
            | opcode::VIZ_QUERY
            | opcode::WAIT_FOR_IDLE
            | opcode::IM_LOAD
            | opcode::IM_LOAD_IMMEDIATE
            | opcode::INVALIDATE_STATE
            | opcode::EVENT_WRITE
            | opcode::CONTEXT_UPDATE => reader.skip(count),
            _ => self.fail(format_args!(
                "type-3 opcode {op:#04X} ({count} words) is not supported yet"
            )),
        }
    }

    /// The first register a `SET_CONSTANT` or `LOAD_ALU_CONSTANT` writes: an
    /// index into one of the constant blocks, by type.
    fn constant_base(&self, offset_type: u32) -> u32 {
        let index = offset_type & 0x7FF;
        match (offset_type >> 16) & 0xFF {
            0 => 0x4000 + index, // ALU constants
            1 => 0x4800 + index, // fetch constants
            2 => 0x4900 + index, // boolean constants
            3 => 0x4908 + index, // loop constants
            4 => 0x2000 + index, // context registers
            other => self.fail(format_args!("constant type {other} is not known")),
        }
    }

    /// A swap reached the GPU: the frame before it is done, and is shown at
    /// the next vblank after the last frame's (at once if one has passed).
    fn swap(&mut self) {
        self.shown_at = vblank::wait_past(self.shown_at);
        if self.shared.frames.fetch_add(1, Ordering::Relaxed) == 0 {
            println!("The GPU reached the first frame's swap.");
        }
    }

    /// The GPU's clock, as `EVENT_WRITE_SHD` writes it: Direct3D only reads it
    /// for frame-time statistics, so microseconds since the start, and never
    /// 0, which Direct3D takes as not yet written.
    fn clock(&self) -> u32 {
        (self.started.elapsed().as_micros() as u32).max(1)
    }

    /// The value a wait looks at: a register, or a word of memory at a
    /// packet-given address.
    fn poll(&self, memory: bool, address: u32) -> u32 {
        if memory {
            let (physical, endian) = split_address(address);
            endian.read_guest(self.mem.load_u32(self.guest_address(physical)))
        } else {
            self.register(address)
        }
    }

    /// Writes `value` to memory at a packet-given address.
    /// For `EVENT_WRITE_ZPD`: clears the sample counts, and at a query's
    /// end reports `FAKE_PASSED` samples passed.
    fn write_sample_counts(&self) {
        use sample_counts::*;
        let at = self.guest_address(self.register(reg::RB_SAMPLE_COUNT_ADDR));
        let ended = |a, b| {
            self.mem.load_u32(at + a) == QUERY_ENDED && self.mem.load_u32(at + b) == QUERY_ENDED
        };
        let end = ended(ZPASS_A, ZPASS_B) || ended(ZFAIL_A, ZFAIL_B);
        self.mem.write_bytes(at, &[0; SIZE as usize]);
        if end {
            self.mem.store_u32(at + TOTAL_A, FAKE_PASSED.swap_bytes());
            self.mem.store_u32(at + ZPASS_A, FAKE_PASSED.swap_bytes());
        }
    }

    fn write_memory(&self, address: u32, value: u32) {
        let (physical, endian) = split_address(address);
        self.mem
            .store_u32(self.guest_address(physical), endian.write_guest(value));
    }

    fn register(&self, index: u32) -> u32 {
        if index >= COUNT {
            self.fail(format_args!("register {index:#X} is out of range"));
        }
        if index < MMIO_COUNT {
            self.mem.load_u32(mmio_address(index))
        } else {
            self.upper_registers[(index - MMIO_COUNT) as usize]
        }
    }

    fn write_register(&mut self, index: u32, value: u32) {
        if index >= COUNT {
            self.fail(format_args!("register {index:#X} is out of range"));
        }
        if index < MMIO_COUNT {
            self.mem.store_u32(mmio_address(index), value);
        } else {
            self.upper_registers[(index - MMIO_COUNT) as usize] = value;
        }
        let scratch = index.wrapping_sub(reg::SCRATCH_REG0);
        if scratch < reg::SCRATCH_COUNT {
            let enabled = self.register(reg::SCRATCH_UMSK);
            if enabled & (1 << scratch) != 0 {
                let physical = self.register(reg::SCRATCH_ADDR) + scratch * 4;
                let endian = Endian::from_bits(enabled >> 16);
                self.mem
                    .store_u32(self.guest_address(physical), endian.write_guest(value));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::PHYSICAL_VIEW_4K;
    use crate::memory::GuestMemory;

    /// Physical addresses of the test's ring, indirect buffer and data.
    const RING: u32 = 0x10_0000;
    const RING_SIZE: u32 = 0x100;
    const BUFFER: u32 = 0x11_0000;
    const DATA: u32 = 0x12_0000;

    fn setup() -> CommandProcessor<'static> {
        setup_with(Box::new(|_| {}))
    }

    fn setup_with(interrupt: Box<dyn FnMut(u32)>) -> CommandProcessor<'static> {
        let mem: &'static GuestMemory = Box::leak(Box::new(GuestMemory::reserve().unwrap()));
        mem.commit(reg::MMIO_BASE, reg::MMIO_SIZE).unwrap();
        mem.commit(GPU_WINDOW_BASE, GPU_WINDOW_SIZE).unwrap();
        mem.commit_physical(RING, 0x3_0000).unwrap();
        let shared = Arc::new(Shared::default());
        shared.set_read_pointer_write_back(DATA + 0x3C);
        CommandProcessor::new(mem, RING, RING_SIZE, shared, interrupt)
    }

    /// Writes `words` into the ring from where the processor will read, and
    /// moves the write pointer past them.
    fn submit(cp: &CommandProcessor, words: &[u32]) {
        let mask = RING_SIZE / 4 - 1;
        let start = cp.mem.load_u32(mmio_address(reg::CP_RB_WPTR));
        for (i, &word) in words.iter().enumerate() {
            let index = (start + i as u32) & mask;
            cp.mem.store_u32(cp.guest_address(RING) + index * 4, word);
        }
        cp.mem.store_u32(
            mmio_address(reg::CP_RB_WPTR),
            (start + words.len() as u32) & mask,
        );
    }

    #[test]
    fn fences_and_the_read_pointer_are_written_back() {
        let mut cp = setup();
        // As Direct3D closes a segment: INVALIDATE_STATE, then the fence
        // (big-endian, endian bits 2), and a little-endian write.
        submit(
            &cp,
            &[
                0xC000_3B00,
                0x7FFF,
                0xC002_5800,
                3,
                DATA | 2,
                0x1234_5678,
                0xC002_5800,
                3,
                (DATA + 4) | 0,
                0x1122_3344,
            ],
        );
        assert!(cp.process_ring());
        let data = cp.guest_address(DATA);
        assert_eq!(cp.mem.load_u32(data), 0x1234_5678);
        assert_eq!(cp.mem.load_u32(data + 4), 0x4433_2211);
        assert_eq!(cp.mem.load_u32(data + 0x3C), 10);
        assert_eq!(cp.register(reg::CP_RB_RPTR), 10);
        assert!(!cp.process_ring());
        // The 4K view sees the same memory, one page on.
        let e_view = view_address(PHYSICAL_VIEW_4K, DATA).unwrap();
        assert_eq!(cp.mem.load_u32(e_view), 0x1234_5678);
    }

    #[test]
    fn interrupts_are_raised_on_each_cpu_in_the_mask() {
        let raised = Arc::new(Mutex::new(Vec::new()));
        let seen = raised.clone();
        let mut cp = setup_with(Box::new(move |cpu| seen.lock().unwrap().push(cpu)));
        // As the title screen's: INTERRUPT with one word, then a write that
        // shows the packet after it still runs.
        submit(&cp, &[0xC000_5400, 0b10_0101, 0xC001_3D00, DATA | 2, 7]);
        assert!(cp.process_ring());
        assert_eq!(*raised.lock().unwrap(), [0, 2, 5]);
        assert_eq!(cp.mem.load_u32(cp.guest_address(DATA)), 7);
    }

    #[test]
    fn screen_extents_are_written_as_16_bit_values() {
        let mut cp = setup();
        // As the menu's, to a 16-bit-swapped address: the CPU then reads
        // them as big-endian halves.
        submit(&cp, &[0xC001_5A00, 0x0000_0002, DATA | 1]);
        assert!(cp.process_ring());
        let at = cp.guest_address(DATA);
        let halves: Vec<u16> = (0..6).map(|i| cp.mem.load_u16(at + 2 * i)).collect();
        assert_eq!(halves, SCREEN_EXTENTS);
    }

    #[test]
    fn occlusion_queries_report_samples_passed_at_their_end() {
        use sample_counts::*;
        let mut cp = setup();
        cp.write_register(reg::RB_SAMPLE_COUNT_ADDR, DATA);
        let at = cp.guest_address(DATA);
        let words = |cp: &CommandProcessor| -> Vec<u32> {
            (0..8)
                .map(|i| cp.mem.load_u32(at + 4 * i).swap_bytes())
                .collect()
        };

        // Its start: the counts are cleared.
        cp.mem.write_bytes(at, &[0xAB; SIZE as usize]);
        submit(&cp, &[0xC000_5B00, 0x15]);
        assert!(cp.process_ring());
        assert_eq!(words(&cp), [0; 8]);

        // Its end, as Direct3D marks it.
        cp.mem.store_u32(at + ZPASS_A, QUERY_ENDED);
        cp.mem.store_u32(at + ZPASS_B, QUERY_ENDED);
        submit(&cp, &[0xC000_5B00, 0x15]);
        assert!(cp.process_ring());
        assert_eq!(words(&cp), [1000, 0, 0, 0, 1000, 0, 0, 0]);
    }

    #[test]
    fn the_ring_wraps() {
        let mut cp = setup();
        let words = RING_SIZE / 4;
        // Fill all but 2 words with type-2 NOPs, then a packet across the end.
        submit(&cp, &vec![0x8000_0000; words as usize - 2]);
        assert!(cp.process_ring());
        submit(&cp, &[0xC001_3D00, DATA | 2, 0xCAFE_F00D]);
        assert!(cp.process_ring());
        assert_eq!(cp.mem.load_u32(cp.guest_address(DATA)), 0xCAFE_F00D);
        assert_eq!(cp.read_index, 1);
    }

    #[test]
    fn indirect_buffers_run_and_scratch_registers_write_back() {
        let mut cp = setup();
        let ib = [
            // SCRATCH_ADDR, then SCRATCH_UMSK as Direct3D sets them.
            0x0000_01DD,
            DATA + 0x20,
            0x0000_01DC,
            0x0002_0033,
            // Scratch registers 0 and 2 (only 0 is written back).
            0x0002_0578,
            0xAAAA_AAAA,
            0xBBBB_BBBB,
            0xCCCC_CCCC,
        ];
        for (i, &word) in ib.iter().enumerate() {
            cp.mem
                .store_u32(cp.guest_address(BUFFER) + i as u32 * 4, word);
        }
        submit(&cp, &[0xC001_3F00, BUFFER, ib.len() as u32]);
        assert!(cp.process_ring());
        let scratch = cp.guest_address(DATA + 0x20);
        assert_eq!(cp.mem.load_u32(scratch), 0xAAAA_AAAA);
        assert_eq!(cp.mem.load_u32(scratch + 4), 0xBBBB_BBBB);
        assert_eq!(cp.mem.load_u32(scratch + 8), 0);
        assert_eq!(cp.register(reg::SCRATCH_REG0 + 2), 0xCCCC_CCCC);
    }

    #[test]
    fn waits_and_conditional_writes_look_at_registers_and_memory() {
        let mut cp = setup();
        cp.mem.store_u32(cp.guest_address(DATA), 5);
        submit(
            &cp,
            &[
                // As Direct3D's coherency request: COHER_STATUS_HOST, then wait for
                // its busy bit to be clear.
                0x0000_0A31,
                0x0300_0000,
                0xC004_3C00,
                3,
                0xA31,
                0,
                0x8000_0000,
                8,
                // Wait for memory >= 5, then write register 0x100 if it is 5.
                0xC004_3C00,
                WAIT_MEMORY | 5,
                DATA | 2,
                5,
                0xFFFF_FFFF,
                8,
                0xC005_4500,
                WAIT_MEMORY | 3,
                DATA | 2,
                5,
                0xFFFF_FFFF,
                0x100,
                77,
                // Read-modify-write it: & 0xF | 0x100.
                0xC002_2100,
                0x100,
                0xF,
                0x100,
            ],
        );
        assert!(cp.process_ring());
        assert_eq!(cp.register(0x100), (77 & 0xF) | 0x100);
    }

    #[test]
    fn the_window_reaches_cpu_memory() {
        let mut cp = setup();
        submit(
            &cp,
            &[
                // As Direct3D sets the window up, then has the GPU write a
                // worker's mailbox through it.
                0x0003_0A02,
                0xC010_0000,
                0x07F0_0000,
                0xC000_0000,
                0x0010_0000,
                0xC002_5800,
                3,
                0xC000_0102,
                0x7F10_0000,
            ],
        );
        assert!(cp.process_ring());
        assert_eq!(cp.mem.load_u32(GPU_WINDOW_BASE + 0x100), 0x7F10_0000);
    }

    #[test]
    fn constants_land_in_their_blocks() {
        let mut cp = setup();
        submit(
            &cp,
            &[
                0xC002_2D00,
                0x0001_0003,
                0x11,
                0x22, // fetch constants 3 and 4
                0xC001_5500,
                0x4005,
                0x33, // ALU constant 5
            ],
        );
        assert!(cp.process_ring());
        assert_eq!(cp.register(0x4803), 0x11);
        assert_eq!(cp.register(0x4804), 0x22);
        assert_eq!(cp.register(0x4005), 0x33);
    }
}
