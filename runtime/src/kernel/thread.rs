//! Guest threads. Each runs on a host thread of its own, with its own
//! context, guest stack, and the per-thread blocks the console keeps in guest
//! memory: the processor control region (PCR) that r13 points at, the kernel
//! thread object (KTHREAD), and thread-local storage.
//!
//! Offsets in these blocks are the ones the game's code reads directly (it
//! inlines GetCurrentThreadId, GetLastError and TLS access), or else Xenia's.

use std::io;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

use super::Kernel;
use crate::context::{PPCContext, Reg};
use crate::function_table;

/// Processor control region: per thread here, as the game only reads the
/// fields that differ per thread.
mod pcr {
    pub const SIZE: u32 = 0x2D8;
    /// The thread's static TLS block.
    pub const TLS: u32 = 0x000;
    /// The PCR's own address.
    pub const SELF: u32 = 0x030;
    /// Highest address of the stack, and lowest.
    pub const STACK_BASE: u32 = 0x070;
    pub const STACK_LIMIT: u32 = 0x074;
    /// The KTHREAD.
    pub const CURRENT_THREAD: u32 = 0x100;
    /// u8: the hardware thread (0-5) this one runs on.
    pub const CURRENT_CPU: u32 = 0x10C;
}

/// Kernel thread object.
mod kthread {
    pub const SIZE: u32 = 0xAB0;
    /// u8: the dispatcher header's object type.
    pub const TYPE: u32 = 0x000;
    pub const THREAD_ID: u32 = 0x14C;
    /// Zero at creation, then the game's own (inlined Get/SetLastError).
    #[allow(dead_code, reason = "on record for the kernel's error paths")]
    pub const LAST_ERROR: u32 = 0x160;
}

/// Dispatcher object type of a thread.
const THREAD_OBJECT: u8 = 6;

/// Stack of the host thread a guest thread runs on. The recompiled code needs
/// far more than the guest stack: every guest call is a host call too.
const HOST_STACK_SIZE: usize = 16 << 20;

/// Space left above the initial stack pointer, for a caller's frame that
/// guest code may write into (the parameter save area).
const STACK_TOP_RESERVE: u32 = 0x100;

/// Where a new guest thread starts.
pub struct Start {
    pub entry: u32,
    pub stack_size: u32,
    /// r3 and r4 at entry.
    pub args: [u64; 2],
}

/// Creates a guest thread and starts it running `start.entry`. Returns its
/// guest thread id and the host thread, which ends when the entry returns.
pub fn spawn(kernel: &'static Kernel, start: Start) -> io::Result<(u32, JoinHandle<()>)> {
    let entry = function_table::lookup(&kernel.memory, start.entry).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "no recompiled function at thread entry {:#010X}",
                start.entry
            ),
        )
    })?;

    let id = kernel.next_thread_id.fetch_add(1, Ordering::Relaxed);
    let blocks = ThreadBlocks::create(kernel, id, start.stack_size)?;
    kernel
        .threads
        .lock()
        .unwrap()
        .insert(id, ThreadInfo { tls: blocks.tls });

    let handle = std::thread::Builder::new()
        .name(format!("guest {id}"))
        .stack_size(HOST_STACK_SIZE)
        .spawn(move || {
            // Here, so the context takes this host thread's FP control word.
            let mut ctx = PPCContext::new();
            ctx.r1 = Reg(u64::from(blocks.stack_top - STACK_TOP_RESERVE));
            ctx.r13 = Reg(u64::from(blocks.pcr));
            ctx.r3 = Reg(start.args[0]);
            ctx.r4 = Reg(start.args[1]);
            crate::crash::set_thread_context(&*ctx);
            // SAFETY: a recompiled function, called as the recompiled code
            // calls one: with a context set up for a fresh guest thread and
            // the base of guest memory, which lives as long as the kernel.
            unsafe { entry(&mut ctx, kernel.memory.base()) };
            crate::crash::set_thread_context(std::ptr::null());
        })?;
    Ok((id, handle))
}

/// A guest thread's blocks in guest memory.
struct ThreadBlocks {
    pcr: u32,
    tls: u32,
    stack_top: u32,
}

impl ThreadBlocks {
    fn create(kernel: &Kernel, id: u32, stack_size: u32) -> io::Result<ThreadBlocks> {
        let mem = &kernel.memory;

        let stack_bottom = kernel.stacks.alloc(mem, stack_size, 0)?;
        let stack_top = stack_bottom + stack_size.next_multiple_of(0x1000);

        // TLS: the static block, with the image's initial data, and the
        // dynamic slots (KeTlsAlloc) in the words just below it.
        let tls = kernel.xex.tls.unwrap_or_default();
        let slots_size = (tls.slot_count * 4).next_multiple_of(16);
        let tls_block = kernel.system.alloc(mem, slots_size + tls.data_size, 0)?;
        let tls_static = tls_block + slots_size;
        let mut data = vec![0; tls.raw_data_size.min(tls.data_size) as usize];
        mem.read_bytes(tls.raw_data_address, &mut data);
        mem.write_bytes(tls_static, &data);

        let kthread = kernel.system.alloc(mem, kthread::SIZE, 0)?;
        mem.store_u8(kthread + kthread::TYPE, THREAD_OBJECT);
        mem.store_u32(kthread + kthread::THREAD_ID, id);

        let pcr = kernel.system.alloc(mem, pcr::SIZE, 0)?;
        mem.store_u32(pcr + pcr::TLS, tls_static);
        mem.store_u32(pcr + pcr::SELF, pcr);
        mem.store_u32(pcr + pcr::STACK_BASE, stack_top);
        mem.store_u32(pcr + pcr::STACK_LIMIT, stack_bottom);
        mem.store_u32(pcr + pcr::CURRENT_THREAD, kthread);
        mem.store_u8(pcr + pcr::CURRENT_CPU, 0);

        Ok(ThreadBlocks {
            pcr,
            tls: tls_static,
            stack_top,
        })
    }
}

/// The calling guest thread's KTHREAD, read from the PCR its r13 points at.
pub fn current_kthread(mem: &crate::memory::GuestMemory, ctx: &PPCContext) -> u32 {
    mem.load_u32(ctx.r13.u32() + pcr::CURRENT_THREAD)
}

/// The calling guest thread's static TLS block, read from its PCR. Dynamic
/// TLS slot `n` is the word at `- (n + 1) * 4` from it.
pub fn current_tls(mem: &crate::memory::GuestMemory, ctx: &PPCContext) -> u32 {
    mem.load_u32(ctx.r13.u32() + pcr::TLS)
}

/// Guest address of dynamic TLS slot `index` for the thread whose static
/// TLS block is at `tls`.
pub fn tls_slot(tls: u32, index: u32) -> u32 {
    tls - (index + 1) * 4
}

/// A live guest thread, as the kernel keeps track of it.
pub struct ThreadInfo {
    pub tls: u32,
}
